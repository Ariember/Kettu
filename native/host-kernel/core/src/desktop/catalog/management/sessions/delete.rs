use super::*;

const MAX_BATCH_HANDLES: usize = 100;

fn has_live_worktree(record: &SessionRecord) -> bool {
    record
        .worktree
        .as_ref()
        .is_some_and(|wt| !wt.path.is_empty() && !wt.branch.is_empty() && wt.removed.is_none())
}

fn folder_basename(folder: &str) -> String {
    let cleaned = folder.trim_end_matches(['/', '\\']);
    if cleaned.is_empty() {
        return sanitize_label(folder, 120);
    }
    let name = Path::new(cleaned)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(cleaned);
    let label = sanitize_label(name, 120);
    if label.is_empty() {
        sanitize_label(cleaned, 120)
    } else {
        label
    }
}

fn looks_like_worktree_path(folder: &str) -> bool {
    let cleaned = folder.trim_end_matches(['/', '\\']);
    let Some(parent) = Path::new(cleaned).parent() else {
        return false;
    };
    parent
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name == "worktrees")
}

pub(super) fn collect_descendants<'a>(
    records: &'a [SessionRecord],
    root_id: &str,
) -> Vec<&'a SessionRecord> {
    let mut children_by_parent: HashMap<&str, Vec<&SessionRecord>> = HashMap::new();
    for rec in records {
        if let Some(pid) = rec.parent_id.as_deref()
            && pid != rec.id
        {
            children_by_parent.entry(pid).or_default().push(rec);
        }
    }
    let mut visited = HashSet::from([root_id]);
    let mut out = Vec::new();
    let mut queue = std::collections::VecDeque::from([root_id]);
    while let Some(pid) = queue.pop_front() {
        if let Some(children) = children_by_parent.get(pid) {
            for &child in children {
                if visited.insert(child.id.as_str()) {
                    out.push(child);
                    queue.push_back(child.id.as_str());
                }
            }
        }
    }
    out
}

fn root_ids_for<'a>(
    picked_ids: &[&'a str],
    records: &HashMap<&str, &SessionRecord>,
) -> Vec<&'a str> {
    let picked_set: HashSet<&str> = picked_ids.iter().copied().collect();
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for &id in picked_ids {
        if !seen.insert(id) {
            continue;
        }
        let mut chain = HashSet::from([id]);
        let mut cursor = records.get(id).and_then(|r| r.parent_id.as_deref());
        let mut covered = false;
        while let Some(pid) = cursor {
            if !chain.insert(pid) {
                break;
            }
            if picked_set.contains(pid) {
                covered = true;
                break;
            }
            cursor = records.get(pid).and_then(|r| r.parent_id.as_deref());
        }
        if !covered {
            roots.push(id);
        }
    }
    roots
}

fn parse_batch_handles(value: &Value) -> ResultOf<Vec<&str>> {
    let arr = value
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= MAX_BATCH_HANDLES)
        .ok_or(INVALID)?;
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let handle = text(item, 64)?;
        if seen.insert(handle) {
            out.push(handle);
        }
    }
    Ok(out)
}

fn resolve_delete_handle<'a>(
    handle: &str,
    active_sessions: &'a Handles,
    archived_sessions: &'a HashMap<String, (u64, String)>,
) -> ResultOf<(&'a str, Option<u64>)> {
    if let Some((key, _)) = active_sessions.iter().find(|(_, h)| h == handle) {
        return Ok((key.as_str(), None));
    }
    if let Some((key, (at, _))) = archived_sessions.iter().find(|(_, (_, h))| h == handle) {
        if active_sessions
            .iter()
            .any(|(id, h)| h == handle && id.as_str() != key.as_str())
        {
            return Err("conflict");
        }
        return Ok((key.as_str(), Some(*at)));
    }
    Err("not_found")
}

fn write_atomic_aux_json(profile: &Path, name: &str, value: &Value) -> ResultOf<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| FAILED)?;
    if bytes.len() > MAX_AUX_JSON_BYTES {
        return Err(FAILED);
    }
    let dir = profile.join("state");
    let mut temp = tempfile::NamedTempFile::new_in(&dir).map_err(|_| FAILED)?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| FAILED)?;
    temp.persist(dir.join(name)).map_err(|_| FAILED)?;
    Ok(())
}

pub(super) fn inspect_delete(
    profile: &Path,
    directory: &Directory,
    records: &[SessionRecord],
    store: &Value,
    data: &Value,
    active_sessions: &Handles,
    archived_sessions: &HashMap<String, (u64, String)>,
) -> ResultOf<Value> {
    fields(data, &["handles"])?;
    let handles = parse_batch_handles(&data["handles"])?;
    check_host_pending_state(profile)?;

    let raw_rows = store["sessions"].as_array().ok_or(FAILED)?;
    let raw_by_id: HashMap<&str, &Value> = raw_rows
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?, r)))
        .collect();

    let mut entries: Vec<(&str, &SessionRecord)> = Vec::with_capacity(handles.len());
    for &handle in &handles {
        let (key, expected_archived_at) =
            resolve_delete_handle(handle, active_sessions, archived_sessions)?;
        let &record = directory.records.get(key).ok_or("not_found")?;
        if record.archived_at != expected_archived_at {
            return Err("not_found");
        }
        if !linkable_session(record) || !is_listed_session(record, &directory.records) {
            return Err(RESTRICTED);
        }
        entries.push((handle, record));
    }

    let picked_ids: Vec<&str> = entries.iter().map(|(_, r)| r.id.as_str()).collect();
    let root_ids = root_ids_for(&picked_ids, &directory.records);
    let root_set: HashSet<&str> = root_ids.iter().copied().collect();
    let root_handles: Vec<&str> = entries
        .iter()
        .filter(|(_, r)| root_set.contains(r.id.as_str()))
        .map(|(h, _)| *h)
        .collect();

    let mut descendant_ids: HashSet<&str> = HashSet::new();
    for &root_id in &root_ids {
        for desc in collect_descendants(records, root_id) {
            descendant_ids.insert(desc.id.as_str());
        }
    }

    let mut running_items = Vec::new();
    for &id in root_ids.iter().chain(descendant_ids.iter()) {
        let Some(&rec) = directory.records.get(id) else {
            return Err(FAILED);
        };
        if !matches!(rec.origin, SessionOrigin::User | SessionOrigin::Subagent)
            || !linkable_session(rec)
            || !is_listed_session(rec, &directory.records)
        {
            return Err(RESTRICTED);
        }
        let raw = raw_by_id.get(id).ok_or(FAILED)?;
        let waiting = directory.waiting.get(id).copied().unwrap_or(0)
            + rec.waiting_decisions.len()
            + usize::from(has_folder_question(profile, id)?);
        let queued = ["queue", "pendingInterSession"]
            .iter()
            .filter_map(|key| raw[*key].as_array())
            .map(Vec::len)
            .sum::<usize>();
        for (kind, count) in [
            ("waiting", waiting),
            ("queued", queued),
            ("interrupted", usize::from(!raw["interrupted"].is_null())),
            ("scheduled", usize::from(!raw["continueAt"].is_null())),
        ] {
            if count > 0 {
                let label = rec
                    .custom_title
                    .as_deref()
                    .or(rec.title.as_deref())
                    .unwrap_or(id);
                running_items.push(json!({
                    "kind": kind,
                    "name": sanitize_label(label, 120),
                    "count": count,
                }));
            }
        }
    }

    let mut folder_stakes = Vec::new();
    let mut seen_folders: HashSet<String> = HashSet::new();
    let mut worktrees = Vec::new();
    for &(handle, record) in &entries {
        let (folder, branch) = if let Some(wt) = &record.worktree {
            if !has_live_worktree(record) {
                continue;
            }
            let branch = sanitize_label(&wt.branch, 120);
            worktrees.push(json!({
                "handle": handle,
                "branch": branch,
                "folderName": folder_basename(&wt.path),
                "inspectFailed": true,
            }));
            (wt.path.as_str(), Some(branch))
        } else if !record.project_path.is_empty() {
            (record.project_path.as_str(), None)
        } else {
            continue;
        };
        if seen_folders.insert(path_key(folder, HOST_IS_WINDOWS)) {
            folder_stakes.push(json!({
                "folderName": folder_basename(folder),
                "files": Value::Null,
                "isWorktree": branch.is_some() || looks_like_worktree_path(folder),
                "branch": branch,
            }));
        }
    }

    // The catalog sees persisted queues, but cannot verify live tasks or Git state.
    let can_archive = entries.iter().all(|(_, record)| {
        if record.archived_at.is_some() {
            return false;
        }
        let waiting = directory.waiting.get(&record.id).copied().unwrap_or(0);
        waiting == 0 && record.waiting_decisions.is_empty()
    });

    Ok(json!({
        "action": "inspectDelete",
        "handles": entries.iter().map(|(h, _)| *h).collect::<Vec<_>>(),
        "rootHandles": root_handles,
        "descendantCount": descendant_ids.len(),
        "folders": folder_stakes,
        "runningWork": {
            "items": running_items,
            "unverified": true,
        },
        "worktrees": worktrees,
        "canDeleteAtOnce": false,
        "canArchive": can_archive,
    }))
}

pub(super) fn delete_session(
    management: &mut Management,
    profile: &Path,
    directory: &Directory,
    records: &[SessionRecord],
    store: &mut Index<'_>,
    data: &Value,
    active_sessions: &Handles,
) -> ResultOf<Value> {
    fields(data, &["handle", "removeWorktree"])?;
    let handle = text(&data["handle"], 64)?;
    let remove_worktree = match data.get("removeWorktree") {
        None => "none",
        Some(v) => match v.as_str() {
            Some(choice @ ("none" | "keep_branch" | "delete_branch")) => choice,
            _ => return Err(INVALID),
        },
    };
    check_host_pending_state(profile)?;

    let (key, expected_archived_at) = {
        let (k, at) =
            resolve_delete_handle(handle, active_sessions, &management.archived_sessions)?;
        (k.to_owned(), at)
    };

    let Some(&record) = directory.records.get(key.as_str()) else {
        management.archived_sessions.remove(&key);
        return Ok(json!({
            "action": "delete",
            "key": key,
            "deleted": [key],
            "worktreeRemoved": false,
            "alreadyGone": true,
        }));
    };
    if record.archived_at != expected_archived_at {
        return Err("conflict");
    }
    if record.origin == SessionOrigin::Subagent {
        return Err(RESTRICTED);
    }
    if record.origin != SessionOrigin::User {
        return Err(RESTRICTED);
    }
    if !linkable_session(record) || !is_listed_session(record, &directory.records) {
        return Err(RESTRICTED);
    }
    if record.archived_at.is_none() {
        let waiting = directory.waiting.get(&record.id).copied().unwrap_or(0);
        if waiting > 0 || !record.waiting_decisions.is_empty() {
            return Err("session_busy");
        }
    }
    if remove_worktree != "none" && record.parent_id.is_none() && has_live_worktree(record) {
        return Err(UNSUPPORTED);
    }

    let descendants = collect_descendants(records, &key);
    let mut cascade: Vec<&SessionRecord> = Vec::with_capacity(1 + descendants.len());
    cascade.push(record);
    cascade.extend(descendants);

    let raw_rows = store.value["sessions"].as_array().ok_or(FAILED)?;
    let raw_by_id: HashMap<&str, &Value> = raw_rows
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?, r)))
        .collect();

    let mut purge_draft_ids: Vec<String> = Vec::new();
    let mut all_ids: Vec<String> = Vec::with_capacity(cascade.len());

    // Pre-flight verification across the entire cascade BEFORE mutating any file or DB.
    for item in &cascade {
        if !matches!(item.origin, SessionOrigin::User | SessionOrigin::Subagent) {
            return Err(RESTRICTED);
        }
        if item.routine_id.is_some()
            || item.task_id.is_some()
            || item.bot_id.is_some()
            || item.has_side
        {
            return Err(RESTRICTED);
        }
        if let Some(wt) = &item.worktree
            && wt.pending
        {
            return Err("session_busy");
        }
        let waiting = directory.waiting.get(&item.id).copied().unwrap_or(0);
        if waiting > 0
            || !item.waiting_decisions.is_empty()
            || has_folder_question(profile, &item.id)?
        {
            return Err("session_busy");
        }
        let raw = raw_by_id.get(item.id.as_str()).ok_or(FAILED)?;
        if !raw["queue"].is_null() && !raw["queue"].as_array().is_some_and(Vec::is_empty) {
            return Err("session_busy");
        }
        if !raw["pendingInterSession"].is_null()
            && !raw["pendingInterSession"]
                .as_array()
                .is_some_and(Vec::is_empty)
        {
            return Err("session_busy");
        }
        if !raw["interrupted"].is_null() || !raw["continueAt"].is_null() {
            return Err("session_busy");
        }
        if !raw["movedChat"].is_null() {
            return Err(RESTRICTED);
        }
        if crate::desktop::drafts::has_session_draft(profile, &item.id)? {
            purge_draft_ids.push(item.id.clone());
        }
        all_ids.push(item.id.clone());
    }

    let delete_set: HashSet<&str> = all_ids.iter().map(String::as_str).collect();

    // Prepare agent-inbox.json cleanup before committing sessions.json.
    let updated_inbox = if let Some(mut raw_inbox) =
        read_safe_json(profile, &["state", "agent-inbox.json"], MAX_AUX_JSON_BYTES)?
    {
        let obj = require_object(&raw_inbox)?;
        require_version(obj, AGENT_INBOX_VERSION)?;
        let items = obj.get("items").and_then(Value::as_array).ok_or(FAILED)?;
        let kept: Vec<Value> = items
            .iter()
            .filter(|item| {
                item.get("sessionId")
                    .and_then(Value::as_str)
                    .is_none_or(|sid| !delete_set.contains(sid))
            })
            .cloned()
            .collect();
        if kept.len() != items.len() {
            raw_inbox["items"] = Value::Array(kept);
            Some(raw_inbox)
        } else {
            None
        }
    } else {
        None
    };

    // Remove deleted rows and prune dangling leftSubSessions pointers.
    let sessions_arr = store.value["sessions"].as_array_mut().ok_or(FAILED)?;
    sessions_arr.retain(|row| row["id"].as_str().is_none_or(|id| !delete_set.contains(id)));
    for row in sessions_arr.iter_mut() {
        if let Some(left) = row.get_mut("leftSubSessions").and_then(Value::as_array_mut) {
            left.retain(|v| v.as_str().is_none_or(|id| !delete_set.contains(id)));
            if left.is_empty() {
                forget(row, "leftSubSessions");
            }
        }
    }
    db::delete_sessions(store, db::open_threads_write(profile)?.as_mut(), &all_ids)?;

    // Update auxiliary files only after the index and threads have both committed.
    if let Some(inbox) = updated_inbox {
        let _ = write_atomic_aux_json(profile, "agent-inbox.json", &inbox);
    }

    // Purge plain-text composer drafts for deleted sessions (best-effort cleanup).
    for sid in &purge_draft_ids {
        let _ = crate::desktop::drafts::purge_session(profile, sid);
    }

    for sid in &all_ids {
        management.archived_sessions.remove(sid);
    }

    Ok(json!({
        "action": "delete",
        "key": key,
        "deleted": all_ids,
        "worktreeRemoved": false,
    }))
}
