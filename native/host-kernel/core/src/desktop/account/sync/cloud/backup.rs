//! Preserve a rollback point before applying a pull. Retire files only after
//! their replacements are durable and the index points to them.
use super::*;

pub(super) fn backup(
    profile: &Path,
    id: &str,
    local: &Value,
    automatic: bool,
    count: usize,
) -> ResultOf<()> {
    let dir = sync_account_data_dir(profile, id).join("backups");
    let index = dir.join("index.json");
    store::ensure_private_dir(profile, &dir).map_err(|_| "storage")?;
    let mut saved: Value =
        match read_checked_file(&index, MAX_META_FILE_BYTES).map_err(|_| "storage")? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| "storage")?,
            None if fs::read_dir(&dir).map_err(|_| "storage")?.next().is_none() => {
                json!({"version":1,"snapshots":[]})
            }
            None => return Err("storage"),
        };
    if saved["version"] != BACKUP_INDEX_VERSION {
        return Err("storage");
    }
    let records = saved["snapshots"].as_array_mut().ok_or("storage")?;
    if records.len() > SYNC_MAX_BACKUPS
        || records.iter().any(|r| {
            !r["id"].as_str().is_some_and(is_valid_snapshot_id)
                || r.get("automatic").is_some_and(|v| !v.is_boolean())
        })
    {
        return Err("storage");
    }
    let mut ids = HashSet::new();
    if records.iter().any(|r| !ids.insert(r["id"].as_str())) {
        return Err("storage");
    }
    let expired = if records.len() == SYNC_MAX_BACKUPS {
        let last = records
            .iter()
            .rposition(|r| r["automatic"] == true)
            .unwrap_or(records.len() - 1);
        let retired = records.remove(last);
        let file = dir.join(format!("{}.json", retired["id"].as_str().ok_or("storage")?));
        check_regular_file_or_missing(&file).map_err(|_| "storage")?;
        Some(file)
    } else {
        None
    };
    let at = now();
    let snapshot_id = format!("snap_{at}_{:08x}", getrandom::u32().map_err(|_| "storage")?);
    let file = dir.join(format!("{snapshot_id}.json"));
    if check_regular_file_or_missing(&file).map_err(|_| "storage")? {
        return Err("storage");
    }
    let mut meta = json!({"id":snapshot_id,"createdAt":at,"reason":"pre-sync-apply","domains":["settings"],"itemCount":count,"sizeBytes":0});
    if automatic {
        meta["automatic"] = json!(true);
    }
    let mut body = json!({"snapshot":meta,"state":{"settings":local}});
    body["snapshot"]["sizeBytes"] = json!(serde_json::to_vec(&body).map_err(|_| "storage")?.len());
    records.insert(0, body["snapshot"].clone());
    store::write_file_atomic(&file, &serde_json::to_vec(&body).map_err(|_| "storage")?)
        .map_err(|_| "storage")?;
    if store::write_file_atomic(&index, &serde_json::to_vec(&saved).map_err(|_| "storage")?)
        .is_err()
    {
        fs::remove_file(&file).map_err(|_| "storage")?;
        return Err("storage");
    }
    if let Some(file) = expired {
        match fs::remove_file(file) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err("storage"),
        }
    }
    Ok(())
}

pub(super) fn read(profile: &Path, id: &str, index: usize) -> ResultOf<Value> {
    let LocalMetaResult::Ok(meta) = inspect_local_meta_readonly(profile, id) else {
        return Err("storage");
    };
    let selected = meta.backups.get(index).ok_or(CONFLICT)?;
    let valid = with_profile_state(profile, |st| st.backup_ids.get(index) == Some(&selected.id));
    if !valid {
        return Err(CONFLICT);
    }
    let file = sync_account_data_dir(profile, id)
        .join("backups")
        .join(format!("{}.json", selected.id));
    let bytes = read_checked_file(&file, MAX_META_FILE_BYTES)
        .map_err(|_| "storage")?
        .ok_or("storage")?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| "storage")?;
    if body["snapshot"]["id"] != selected.id
        || body["snapshot"]["createdAt"] != selected.created_at
        || body["snapshot"]["sizeBytes"] != selected.size_bytes
        || body["snapshot"]["domains"] != json!(["settings"])
    {
        return Err(CONFLICT);
    }
    Ok(body["state"]["settings"].clone())
}
