use super::*;

const MAX_BATCH_HANDLES: usize = 100;
const AGENTS_VERSION: u64 = 1;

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

/// Checks whether deleting `agent_id` with a non-empty `acpSessionId` requires the live Node host
/// (upstream deletion and/or usage log sync). Sessions with empty `acpSessionId` never require it.
fn agent_requires_upstream_delete(
    profile: &Path,
    agent_id: &str,
    agents_cache: &mut Option<Option<Value>>,
) -> ResultOf<bool> {
    let harness = harness_of(agent_id);
    if matches!(harness, "codex" | "claude-code" | "opencode" | "pi") {
        return Ok(true);
    }
    if matches!(harness, "cline" | "deepseek" | "dsh") {
        return Ok(false);
    }
    if agents_cache.is_none() {
        let loaded = read_safe_json(profile, &["state", "agents.json"], MAX_AUX_JSON_BYTES)?;
        if let Some(ref raw) = loaded {
            let obj = require_object(raw)?;
            require_version(obj, AGENTS_VERSION)?;
        }
        *agents_cache = Some(loaded);
    }
    let Some(raw) = agents_cache.as_ref().and_then(Option::as_ref) else {
        return Ok(true);
    };
    let Some(entry) = raw
        .get("agents")
        .and_then(Value::as_object)
        .and_then(|m| m.get(agent_id))
        .and_then(Value::as_object)
    else {
        return Ok(true);
    };
    match entry
        .get("capabilities")
        .and_then(Value::as_object)
        .and_then(|caps| caps.get("deleteSession"))
        .and_then(Value::as_bool)
    {
        Some(false) => Ok(false),
        _ => Ok(true),
    }
}

fn row_needs_upstream_delete(
    profile: &Path,
    row: &Value,
    agents_cache: &mut Option<Option<Value>>,
) -> ResultOf<bool> {
    if row["origin"].as_str() == Some("subagent") {
        return Ok(false);
    }
    for owner in std::iter::once(row).chain(row["earlier"].as_array().into_iter().flatten()) {
        let acp = owner["acpSessionId"].as_str().unwrap_or("");
        if acp.is_empty() {
            continue;
        }
        let Some(agent_id) = owner["agentId"].as_str() else {
            return Err(HOST);
        };
        if agent_requires_upstream_delete(profile, agent_id, agents_cache)? {
            return Ok(true);
        }
    }
    Ok(false)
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

fn is_safe_session_copy_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 128
        && session_id != "."
        && session_id != ".."
        && session_id.as_bytes()[0].is_ascii_alphanumeric()
        && session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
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

    let raw_rows = store["sessions"].as_array().ok_or(HOST)?;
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
            return Err(HOST);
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

    // Verify no running/pending work exists across roots and descendants; otherwise delegate.
    for &id in root_ids.iter().chain(descendant_ids.iter()) {
        let Some(&rec) = directory.records.get(id) else {
            return Err(HOST);
        };
        if !matches!(rec.origin, SessionOrigin::User | SessionOrigin::Subagent)
            || !linkable_session(rec)
            || !is_listed_session(rec, &directory.records)
        {
            return Err(HOST);
        }
        let waiting = directory.waiting.get(id).copied().unwrap_or(0);
        if waiting > 0
            || !rec.waiting_decisions.is_empty()
            || rec.has_pending_carry
            || has_folder_question(profile, id)?
        {
            return Err(HOST);
        }
        let raw = raw_by_id.get(id).ok_or(HOST)?;
        if !raw["interrupted"].is_null()
            || (!raw["queue"].is_null() && !raw["queue"].as_array().is_some_and(Vec::is_empty))
            || (!raw["pendingInterSession"].is_null()
                && !raw["pendingInterSession"]
                    .as_array()
                    .is_some_and(Vec::is_empty))
        {
            return Err(HOST);
        }
    }

    let mut unique_folders: Vec<&str> = Vec::new();
    let mut seen_folders: HashSet<String> = HashSet::new();
    for &(_, record) in &entries {
        if has_live_worktree(record) {
            return Err(HOST);
        }
        let folder = if record.worktree.is_some() {
            None
        } else if !record.project_path.is_empty() {
            Some(record.project_path.as_str())
        } else {
            None
        };
        if let Some(folder) = folder {
            let fkey = path_key(folder, HOST_IS_WINDOWS);
            if seen_folders.insert(fkey) {
                unique_folders.push(folder);
            }
        }
    }

    let mut folder_stakes = Vec::with_capacity(unique_folders.len());
    for folder in unique_folders {
        // Real uncommitted file counts for git repositories require git status inspection.
        if is_existing_dir(folder) && is_in_repository(folder) {
            return Err(HOST);
        }
        folder_stakes.push(json!({
            "folderName": folder_basename(folder),
            "files": Value::Null,
            "isWorktree": looks_like_worktree_path(folder),
            "branch": Value::Null,
        }));
    }

    let can_delete_at_once = descendant_ids.is_empty()
        && folder_stakes
            .iter()
            .all(|f| f.get("files").and_then(Value::as_u64) == Some(0));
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
            "items": [],
            "unverified": false,
        },
        "worktrees": [],
        "canDeleteAtOnce": can_delete_at_once,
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
        return Err(HOST);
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
        return Err(HOST);
    }

    let descendants = collect_descendants(records, &key);
    let mut cascade: Vec<&SessionRecord> = Vec::with_capacity(1 + descendants.len());
    cascade.push(record);
    cascade.extend(descendants);

    let raw_rows = store.value["sessions"].as_array().ok_or(HOST)?;
    let raw_by_id: HashMap<&str, &Value> = raw_rows
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?, r)))
        .collect();

    let inbox = read_safe_json(profile, &["state", "agent-inbox.json"], MAX_AUX_JSON_BYTES)?;
    let mut agents_cache: Option<Option<Value>> = None;
    let mut purge_draft_ids: Vec<String> = Vec::new();
    let mut all_ids: Vec<String> = Vec::with_capacity(cascade.len());

    // Pre-flight verification across the entire cascade BEFORE mutating any file or DB.
    for item in &cascade {
        if !matches!(item.origin, SessionOrigin::User | SessionOrigin::Subagent) {
            return Err(HOST);
        }
        if item.routine_id.is_some()
            || item.task_id.is_some()
            || item.bot_id.is_some()
            || item.has_side
            || item.has_pending_carry
        {
            return Err(HOST);
        }
        if let Some(wt) = &item.worktree
            && (wt.pending || wt.path.is_empty())
        {
            return Err(HOST);
        }
        let waiting = directory.waiting.get(&item.id).copied().unwrap_or(0);
        if waiting > 0 || !item.waiting_decisions.is_empty() {
            return Err(if item.id == key && item.archived_at.is_none() {
                "session_busy"
            } else {
                HOST
            });
        }
        if has_folder_question(profile, &item.id)? {
            return Err(HOST);
        }
        let raw = raw_by_id.get(item.id.as_str()).ok_or(HOST)?;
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
        if [
            "interrupted",
            "carry",
            "promptPrefixRef",
            "promptPrefixSnapshot",
            "continueAt",
            "lastRequestReport",
            "movedChat",
        ]
        .iter()
        .any(|name| !raw[*name].is_null())
        {
            return Err(HOST);
        }
        if let Some(ref inbox_val) = inbox
            && references(inbox_val, &item.id)
        {
            return Err(HOST);
        }
        if row_needs_upstream_delete(profile, raw, &mut agents_cache)? {
            return Err(HOST);
        }
        if is_safe_session_copy_id(&item.id)
            && probe_rel_entry(profile, &["attachments", "sent", "sessions", &item.id])?.is_some()
        {
            return Err(HOST);
        }
        if crate::desktop::drafts::has_session_draft(profile, &item.id)? {
            purge_draft_ids.push(item.id.clone());
        }
        all_ids.push(item.id.clone());
    }

    // Open and validate threads.db RW BEFORE mutating sessions.json so any DB issue fails cleanly.
    let mut threads_conn = db::open_threads_write(profile)?;
    if let Some(ref conn) = threads_conn {
        for sid in &all_ids {
            db::check_thread_row_idle(conn, sid)?;
        }
        if db::has_sent_attachment_refs(profile, conn, &all_ids)? {
            return Err(HOST);
        }
    }

    // Commit 1: Remove deleted rows from sessions.json and prune dangling leftSubSessions pointers.
    let delete_set: HashSet<&str> = all_ids.iter().map(String::as_str).collect();
    let sessions_arr = store.value["sessions"].as_array_mut().ok_or(HOST)?;
    sessions_arr.retain(|row| row["id"].as_str().is_none_or(|id| !delete_set.contains(id)));
    for row in sessions_arr.iter_mut() {
        if let Some(left) = row.get_mut("leftSubSessions").and_then(Value::as_array_mut) {
            left.retain(|v| v.as_str().is_none_or(|id| !delete_set.contains(id)));
            if left.is_empty() {
                forget(row, "leftSubSessions");
            }
        }
    }
    store.save()?;

    // Commit 2: Remove deleted threads & prune orphaned external blobs (never return needs_host
    // after sessions.json has been saved).
    if let Some(ref mut conn) = threads_conn {
        db::remove_threads(profile, conn, &all_ids)?;
    }

    // Commit 3: Purge plain-text composer drafts for deleted sessions (best-effort cleanup).
    for sid in &purge_draft_ids {
        let _ = crate::desktop::drafts::purge_session(profile, sid);
    }

    // Commit 4: Prune archived session handles in Management.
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
