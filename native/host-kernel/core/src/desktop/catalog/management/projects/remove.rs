use super::*;
use crate::desktop::history::is_valid_sha256_hex;
use rusqlite::{Connection, OpenFlags, params};

fn write_atomic_json(profile: &Path, segments: &[&str], value: &Value) -> ResultOf<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| FAILED)?;
    if bytes.len() > MAX_AUX_JSON_BYTES {
        return Err(FAILED);
    }
    let mut target = profile.to_path_buf();
    for seg in segments {
        target.push(seg);
    }
    let dir = target.parent().ok_or(FAILED)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| FAILED)?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| FAILED)?;
    temp.persist(&target).map_err(|_| FAILED)?;
    Ok(())
}

fn sqlite_table_exists(conn: &Connection, table: &str) -> ResultOf<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        params![table],
        |row| row.get::<_, i64>(0),
    )
    .map(|v| v != 0)
    .map_err(|_| FAILED)
}

fn text_has_sent_attachment_ref(text: &str) -> bool {
    if !text.contains("attachments") {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    lower.contains("attachments/sent/")
        || lower.contains("attachments\\sent\\")
        || lower.contains("attachments%2fsent%2f")
        || lower.contains("attachments%5csent%5c")
        || lower.contains("attachments/sent\\")
        || lower.contains("attachments\\sent/")
}

fn open_threads_db_rw(profile: &Path) -> ResultOf<Option<Connection>> {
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
    if let Some((_, meta)) = &journal_entry
        && meta.len() > 0
    {
        return Err("host_start_failed");
    }
    let Some((db_path, db_meta)) = db_entry else {
        if wal_entry.is_some() || shm_entry.is_some() || journal_entry.is_some() {
            return Err("host_start_failed");
        }
        return Ok(None);
    };
    if !db_meta.is_file() {
        return Err("host_start_failed");
    }
    let _guard = open_safe_regular_file(&db_path, &db_meta)?;
    drop(_guard);

    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| FAILED)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| FAILED)?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| FAILED)?;
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| FAILED)?;
    if !(0..=THREAD_DB_SCHEMA_VERSION).contains(&ver) {
        return Err(FAILED);
    }
    if ver == 0 && sqlite_table_exists(&conn, "threads")? {
        return Err(FAILED);
    }
    Ok(Some(conn))
}

fn check_threads_cleanup_plan(
    conn: &Connection,
    removed_ids: &[String],
    owned_autofix_keys: &HashSet<String>,
) -> ResultOf<Vec<String>> {
    if !removed_ids.is_empty() {
        if sqlite_table_exists(conn, "session_blob_refs")? {
            let mut stmt = conn
                .prepare("SELECT 1 FROM session_blob_refs WHERE session_id = ?1 LIMIT 1")
                .map_err(|_| FAILED)?;
            for id in removed_ids {
                let has_blob = stmt
                    .query_row(params![id], |_| Ok(()))
                    .map(|()| true)
                    .or_else(|e| match e {
                        rusqlite::Error::QueryReturnedNoRows => Ok(false),
                        _ => Err(FAILED),
                    })?;
                if has_blob {
                    return Err(RESTRICTED);
                }
            }
        }
        if sqlite_table_exists(conn, "threads")? {
            let mut stmt = conn
                .prepare("SELECT session_json FROM threads WHERE session_id = ?1")
                .map_err(|_| FAILED)?;
            for id in removed_ids {
                let mut rows = stmt.query(params![id]).map_err(|_| FAILED)?;
                while let Some(row) = rows.next().map_err(|_| FAILED)? {
                    let json_text: String = row.get(0).map_err(|_| FAILED)?;
                    if text_has_sent_attachment_ref(&json_text) {
                        return Err(RESTRICTED);
                    }
                }
            }
        }
        if sqlite_table_exists(conn, "entries")? {
            let mut stmt = conn
                .prepare(
                    "SELECT json, json_zstd FROM entries WHERE session_id = ?1 AND kind = 'user'",
                )
                .map_err(|_| FAILED)?;
            for id in removed_ids {
                let mut rows = stmt.query(params![id]).map_err(|_| FAILED)?;
                while let Some(row) = rows.next().map_err(|_| FAILED)? {
                    let plain: String = row.get(0).map_err(|_| FAILED)?;
                    if !plain.is_empty() {
                        if text_has_sent_attachment_ref(&plain) {
                            return Err(RESTRICTED);
                        }
                        continue;
                    }
                    let compressed: Option<Vec<u8>> = row.get(1).map_err(|_| FAILED)?;
                    if let Some(blob) = compressed {
                        let decoded =
                            zstd::stream::decode_all(blob.as_slice()).map_err(|_| FAILED)?;
                        let text = std::str::from_utf8(&decoded).map_err(|_| FAILED)?;
                        if text_has_sent_attachment_ref(text) {
                            return Err(RESTRICTED);
                        }
                    }
                }
            }
        }
        if sqlite_table_exists(conn, "set_aside")? {
            let mut stmt = conn
                .prepare("SELECT json FROM set_aside WHERE session_id = ?1")
                .map_err(|_| FAILED)?;
            for id in removed_ids {
                let mut rows = stmt.query(params![id]).map_err(|_| FAILED)?;
                while let Some(row) = rows.next().map_err(|_| FAILED)? {
                    let json_text: String = row.get(0).map_err(|_| FAILED)?;
                    if text_has_sent_attachment_ref(&json_text) {
                        return Err(RESTRICTED);
                    }
                }
            }
        }
    }

    let mut autofix_urls = Vec::new();
    if sqlite_table_exists(conn, "autofix_watches")? {
        let mut stmt = conn
            .prepare("SELECT pr_url, project_path, phase FROM autofix_watches")
            .map_err(|_| FAILED)?;
        let mut rows = stmt.query([]).map_err(|_| FAILED)?;
        while let Some(row) = rows.next().map_err(|_| FAILED)? {
            let pr_url: String = row.get(0).map_err(|_| FAILED)?;
            let project_path: String = row.get(1).map_err(|_| FAILED)?;
            let phase: String = row.get(2).map_err(|_| FAILED)?;
            if owned_autofix_keys.contains(&key(&project_path)) {
                if phase != "idle" {
                    return Err("session_busy");
                }
                autofix_urls.push(pr_url);
            }
        }
    }
    Ok(autofix_urls)
}

fn find_folder_owner<'a>(
    folder_key: &str,
    records: &'a [ProjectRecord],
) -> Option<&'a ProjectRecord> {
    records
        .iter()
        .find(|p| key(&p.path) == folder_key)
        .or_else(|| {
            records
                .iter()
                .find(|p| p.folders.iter().any(|f| key(f) == folder_key))
        })
}

fn has_restricted_session_state(row: &Value) -> bool {
    if !row["draftedOn"].is_null() || !row["promptPrefixSnapshot"].is_null() {
        return true;
    }
    // Drop only the reference with the session. The agent host sweeps shared prefix files.
    let prefix = &row["promptPrefixRef"];
    if prefix.is_null() {
        return false;
    }
    prefix["acpSessionId"].as_str().is_none_or(str::is_empty)
        || prefix["acpSessionId"] != row["acpSessionId"]
        || !prefix["hash"].as_str().is_some_and(is_valid_sha256_hex)
}

pub(super) fn execute(
    manager: &mut Management,
    profile: &Path,
    data: &Value,
    store: &mut Index<'_>,
    records: &[ProjectRecord],
    handles: &Handles,
    groups: Vec<Value>,
) -> ResultOf<(Value, Vec<Value>)> {
    fields(data, &["handle"])?;
    let index = authorize_project(handles, records, &data["handle"])?;
    let owner = &records[index];
    let owner_path = owner.path.clone();
    let owner_key = key(&owner_path);
    let folder_keys: HashSet<String> = std::iter::once(owner_key.clone())
        .chain(owner.folders.iter().map(|f| key(f)))
        .collect();

    // Load and validate sessions.json before any mutation.
    let mut sessions_store = Index::sessions(profile)?;
    let sessions = parse_sessions_file(&sessions_store.value)?;
    let by_id: HashMap<&str, &SessionRecord> =
        sessions.iter().map(|s| (s.id.as_str(), s)).collect();
    if by_id.len() != sessions.len() {
        return Err(FAILED);
    }
    let raw_sessions = sessions_store.value["sessions"].as_array().ok_or(FAILED)?;
    let scratch = ScratchContext::build(
        profile,
        &load_scratch_settings(profile)?,
        records,
        &sessions,
        HOST_IS_WINDOWS,
    );

    // Match SessionManager.sessionBelongsToProjectRoot: primary-path precedence prevents
    // deleting sessions owned by another registered project sharing an extra folder.
    let belongs = |s: &SessionRecord| -> bool {
        if scratch.is_scratch_record(s, &by_id, HOST_IS_WINDOWS) {
            return false;
        }
        if let Some(proj) = owning_project(s, records) {
            return key(&proj.path) == owner_key;
        }
        folder_keys.contains(&key(&s.project_path))
            || s.project_owner
                .as_deref()
                .is_some_and(|o| key(o) == owner_key)
    };

    let mut removed_ids = Vec::new();
    let mut removed_set = HashSet::new();
    for (idx, session) in sessions.iter().enumerate() {
        let root = metadata::resolve_root(session, &by_id);
        if !belongs(session) && !belongs(root) {
            continue;
        }
        // Routine and workflow task histories are preserved across project removal.
        if matches!(root.origin, SessionOrigin::Routine | SessionOrigin::Task) {
            continue;
        }
        let raw_row = raw_sessions.get(idx);
        let has_busy_state = raw_row.is_some_and(|r| {
            ["interrupted", "pendingInterSession"]
                .iter()
                .any(|field| r.get(*field).is_some_and(|v| !v.is_null()))
                || r.get("queue")
                    .and_then(Value::as_array)
                    .is_some_and(|items| !items.is_empty())
        });
        if !session.waiting_decisions.is_empty() || session.has_pending_carry || has_busy_state {
            return Err("session_busy");
        }
        if raw_row.is_some_and(has_restricted_session_state) {
            return Err(RESTRICTED);
        }
        if removed_set.insert(session.id.clone()) {
            removed_ids.push(session.id.clone());
        }
    }

    // Validate drafts store before any mutation.
    let mut draft_ids_to_purge = Vec::new();
    for sid in &removed_ids {
        if crate::desktop::drafts::has_session_draft(profile, sid)? {
            draft_ids_to_purge.push(sid.clone());
        }
    }

    // Fail closed when stored drawings exist for removed sessions.
    if !removed_ids.is_empty()
        && let Some((drawings_path, drawings_meta)) =
            probe_rel_entry(profile, &["state", "drawings"])?
    {
        if !drawings_meta.is_dir() {
            return Err("host_start_failed");
        }
        let mut entries = fs::read_dir(&drawings_path).map_err(|_| FAILED)?;
        if entries.next().is_some() {
            return Err(RESTRICTED);
        }
    }

    // Validate and prepare agent-inbox.json cleanup before any mutation.
    let updated_inbox = if !removed_ids.is_empty()
        && let Some(mut raw_inbox) =
            read_safe_json(profile, &["state", "agent-inbox.json"], MAX_AUX_JSON_BYTES)?
    {
        let obj = require_object(&raw_inbox)?;
        require_version(obj, AGENT_INBOX_VERSION)?;
        let items = obj.get("items").and_then(Value::as_array).ok_or(FAILED)?;
        let before_len = items.len();
        let kept: Vec<Value> = items
            .iter()
            .filter(|item| {
                item.get("sessionId")
                    .and_then(Value::as_str)
                    .is_none_or(|sid| !removed_set.contains(sid))
            })
            .cloned()
            .collect();
        if kept.len() != before_len {
            raw_inbox["items"] = Value::Array(kept);
            Some(raw_inbox)
        } else {
            None
        }
    } else {
        None
    };

    // Validate and prepare folder-questions.json cleanup before any mutation.
    let updated_folder_questions = if !removed_ids.is_empty()
        && let Some(mut raw_fq) = read_safe_json(
            profile,
            &["state", "folder-questions.json"],
            MAX_AUX_JSON_BYTES,
        )? {
        let obj = require_object(&raw_fq)?;
        require_version(obj, FOLDER_QUESTIONS_VERSION)?;
        let sessions_map = obj
            .get("sessions")
            .and_then(Value::as_object)
            .ok_or(FAILED)?;
        if removed_ids.iter().any(|sid| sessions_map.contains_key(sid)) {
            if let Some(map) = raw_fq["sessions"].as_object_mut() {
                for sid in &removed_ids {
                    map.remove(sid);
                }
            }
            Some(raw_fq)
        } else {
            None
        }
    } else {
        None
    };

    // Compute folders exclusively owned by this project for autofix_watches cleanup.
    let mut owned_autofix_keys = HashSet::from([owner_key.clone()]);
    for folder in &owner.folders {
        let fkey = key(folder);
        if find_folder_owner(&fkey, records).is_some_and(|found| key(&found.path) == owner_key) {
            owned_autofix_keys.insert(fkey);
        }
    }

    // Open and inspect state/threads.db before any mutation.
    let mut threads_conn = open_threads_db_rw(profile)?;
    let autofix_urls = if let Some(conn) = &threads_conn {
        check_threads_cleanup_plan(conn, &removed_ids, &owned_autofix_keys)?
    } else {
        Vec::new()
    };

    // Capture any cached image icon before removing the project row.
    let removed_icon_file = store.value["projects"][index]
        .get("icon")
        .and_then(Value::as_object)
        .filter(|icon| icon.get("kind").and_then(Value::as_str) == Some("image"))
        .and_then(|icon| icon.get("value").and_then(Value::as_str))
        .map(str::to_owned);

    // Prepare post-removal projects.json and sessions.json in memory.
    let rows = store.value["projects"].as_array_mut().ok_or(FAILED)?;
    rows.remove(index);
    groups::pin_entry(&mut store.value, &owner_path, false)?;
    let next_records = parse_projects_file(&store.value, HOST_IS_WINDOWS)?.projects;

    if !removed_ids.is_empty() {
        let session_rows = sessions_store.value["sessions"]
            .as_array_mut()
            .ok_or(FAILED)?;
        session_rows.retain(|row| {
            row.get("id")
                .and_then(Value::as_str)
                .is_none_or(|id| !removed_set.contains(id))
        });
    }

    // Build and validate the entire wire snapshot BEFORE writing a single byte to disk.
    let mut result = json!({
        "action": "remove",
        "removedPath": owner_path,
    });
    let next_handles: Vec<(String, String)> = handles
        .iter()
        .filter(|(p, _)| key(p) != owner_key)
        .cloned()
        .collect();
    let next_archives = manager.snapshot_with_sessions(
        profile,
        &store.value,
        &next_records,
        &next_handles,
        groups,
        None,
        false,
        Some(&sessions_store.value),
        &mut result,
    )?;

    // Re-check sessions.json concurrency before the first write.
    if !removed_ids.is_empty()
        && index_bytes(profile, "sessions.json", MAX_SESSIONS_JSON_BYTES)?
            != sessions_store.original
    {
        return Err("conflict");
    }

    // Commit point: projects.json save verifies optimistic concurrency and renames atomically.
    // After this succeeds, all errors are terminal Err(FAILED).
    store.save()?;

    if !removed_ids.is_empty() {
        sessions_store.save().map_err(|_| FAILED)?;
    }

    if let Some(conn) = threads_conn.as_mut()
        && (!removed_ids.is_empty() || !autofix_urls.is_empty())
    {
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        if !removed_ids.is_empty() && sqlite_table_exists(&tx, "threads").unwrap_or(false) {
            let mut stmt = tx
                .prepare("DELETE FROM threads WHERE session_id = ?1")
                .map_err(|_| FAILED)?;
            for sid in &removed_ids {
                stmt.execute(params![sid]).map_err(|_| FAILED)?;
            }
        }
        if !autofix_urls.is_empty() && sqlite_table_exists(&tx, "autofix_watches").unwrap_or(false)
        {
            let mut stmt = tx
                .prepare("DELETE FROM autofix_watches WHERE pr_url = ?1")
                .map_err(|_| FAILED)?;
            for url in &autofix_urls {
                stmt.execute(params![url]).map_err(|_| FAILED)?;
            }
        }
        tx.commit().map_err(|_| FAILED)?;
    }

    if let Some(inbox) = updated_inbox {
        write_atomic_json(profile, &["state", "agent-inbox.json"], &inbox)?;
    }
    if let Some(fq) = updated_folder_questions {
        write_atomic_json(profile, &["state", "folder-questions.json"], &fq)?;
    }
    for sid in &draft_ids_to_purge {
        let _ = crate::desktop::drafts::purge_session(profile, sid).map_err(|_| FAILED)?;
    }
    if let Some(icon_file) = removed_icon_file {
        let remaining = store.value["projects"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        repositories::remove_unused_image_icon(profile, &icon_file, remaining);
    }

    manager.archived_projects = next_archives;
    if !removed_set.is_empty() {
        manager
            .archived_sessions
            .retain(|id, _| !removed_set.contains(id));
    }
    Ok((result, Vec::new()))
}
