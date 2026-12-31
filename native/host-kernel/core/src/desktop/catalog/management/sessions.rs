use super::*;

mod controls;
mod db;
mod delete;
mod fork;
mod local;
pub mod prepared;
pub mod turn;

#[cfg(test)]
mod tests;

struct Directory<'a> {
    records: HashMap<&'a str, &'a SessionRecord>,
    scratch: ScratchContext,
    waiting: HashMap<String, usize>,
    muted: HashSet<String>,
}

impl<'a> Directory<'a> {
    fn load(
        profile: &Path,
        rows: &'a [SessionRecord],
        projects: &[ProjectRecord],
    ) -> ResultOf<Self> {
        let records: HashMap<_, _> = rows.iter().map(|s| (s.id.as_str(), s)).collect();
        if records.len() != rows.len() {
            return Err(HOST);
        }
        Ok(Self {
            records,
            scratch: ScratchContext::build(
                profile,
                &load_scratch_settings(profile)?,
                projects,
                rows,
                HOST_IS_WINDOWS,
            ),
            waiting: load_waiting_suggestions(profile)?,
            muted: load_muted_senders(profile)?,
        })
    }

    fn listed(&self, row: &SessionRecord) -> bool {
        row.origin == SessionOrigin::User
            && linkable_session(row)
            && is_listed_session(row, &self.records)
            && !row
                .parent_id
                .as_deref()
                .and_then(|key| self.records.get(key))
                .is_some_and(|parent| is_archived_session(parent, &self.records))
    }

    fn can_link_parent(&self, child: &SessionRecord, child_scratch: bool, parent_id: &str) -> bool {
        if child.archived_at.is_some() {
            return false;
        }
        let Some(&parent) = self.records.get(parent_id) else {
            return false;
        };
        if parent.id == child.id
            || parent.origin != SessionOrigin::User
            || parent.archived_at.is_some()
            || !linkable_session(parent)
            || !is_listed_session(parent, &self.records)
        {
            return false;
        }
        let parent_scratch = self
            .scratch
            .is_scratch_record(parent, &self.records, HOST_IS_WINDOWS);
        if parent_scratch != child_scratch || parent.project_path != child.project_path {
            return false;
        }
        let mut seen = HashSet::from([child.id.as_str()]);
        let mut cursor = Some(parent);
        while let Some(cur) = cursor {
            if cur.id == child.id {
                return false;
            }
            if !seen.insert(cur.id.as_str()) {
                return true;
            }
            if cur.parent_id.as_deref() == Some(child.id.as_str())
                && cur.archived_at.is_none()
                && self
                    .scratch
                    .is_scratch_record(cur, &self.records, HOST_IS_WINDOWS)
                    == child_scratch
                && cur.project_path == child.project_path
            {
                return false;
            }
            cursor = cur.parent_id.as_deref().and_then(|next_pid| {
                let &next = self.records.get(next_pid)?;
                if next.id == cur.id
                    || next.archived_at.is_some()
                    || next.origin != SessionOrigin::User
                    || !linkable_session(next)
                    || !is_listed_session(next, &self.records)
                    || self
                        .scratch
                        .is_scratch_record(next, &self.records, HOST_IS_WINDOWS)
                        != self
                            .scratch
                            .is_scratch_record(cur, &self.records, HOST_IS_WINDOWS)
                    || next.project_path != cur.project_path
                {
                    None
                } else {
                    Some(next)
                }
            });
        }
        true
    }

    fn project(&self, row: &SessionRecord, handle: &str) -> ResultOf<Value> {
        if !self.listed(row) {
            return Err(RESTRICTED);
        }
        let scratch = self
            .scratch
            .is_scratch_record(row, &self.records, HOST_IS_WINDOWS);
        let parent = row
            .parent_id
            .as_deref()
            .filter(|pid| self.can_link_parent(row, scratch, pid))
            .map(str::to_owned);
        let entry = CatalogEntry {
            record: row,
            scratch,
            raw_parent_id: row.parent_id.clone(),
            resolved_parent_id: parent,
        };
        let mut summary = project_session_summary(&entry, handle, &self.waiting, &self.muted);
        if let Some(at) = row.archived_at {
            summary["archivedAt"] = json!(at);
        }
        Ok(summary)
    }
}

impl Management {
    fn archived_page(
        &mut self,
        directory: &Directory,
        request: &Value,
        index: &Value,
        active_sessions: &Handles,
    ) -> ResultOf<Value> {
        fields(request, &["page"])?;
        self.archived_sessions.retain(|id, (at, _)| {
            directory
                .records
                .get(id.as_str())
                .is_some_and(|row| row.archived_at == Some(*at))
        });
        let page = request["page"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|p| *p <= self.cursors.len())
            .ok_or(INVALID)?;
        let cursor = match page.checked_sub(1) {
            Some(i) => {
                let (time, key) = self.cursors[i].split_once(':').ok_or(INVALID)?;
                Some((time.parse::<u64>().map_err(|_| INVALID)?, key))
            }
            None => None,
        };
        let mut archived: Vec<_> = directory
            .records
            .values()
            .copied()
            .filter(|s| directory.listed(s))
            .filter_map(|s| Some((s.archived_at?, s)))
            .filter(|(at, s)| {
                cursor.is_none_or(|(end, id)| {
                    *at < end || (*at == end && s.id.encode_utf16().cmp(id.encode_utf16()).is_lt())
                })
            })
            .collect();
        archived.sort_unstable_by(|(a, x), (b, y)| {
            b.cmp(a)
                .then_with(|| y.id.encode_utf16().cmp(x.id.encode_utf16()))
        });
        let more = archived.len() > 25;
        archived.truncate(25);
        let auto: HashSet<_> = index["sessions"]
            .as_array()
            .ok_or(HOST)?
            .iter()
            .filter(|r| r["autoArchived"].is_object())
            .filter_map(|r| r["id"].as_str())
            .collect();
        let mut items = Vec::with_capacity(archived.len());
        for &(at, row) in &archived {
            let handle = if let Some((time, existing)) = self.archived_sessions.get(&row.id)
                && *time == at
                && !active_sessions
                    .iter()
                    .any(|(id, h)| h == existing && id != &row.id)
            {
                existing.clone()
            } else {
                archived_handle_exclusive(
                    &mut self.archived_sessions,
                    active_sessions,
                    &row.id,
                    at,
                )?
            };
            let mut summary = directory.project(row, &handle)?;
            if auto.contains(row.id.as_str()) {
                summary["autoArchived"] = json!(true);
            }
            items.push(summary);
        }
        self.cursors.truncate(page);
        if more && let Some((at, row)) = archived.last() {
            self.cursors.push(format!("{at}:{}", row.id));
        }
        Ok(json!({"action":"list","page":page,"sessions":items,"more":more}))
    }

    pub fn sessions(
        &mut self,
        profile: &Path,
        data: &Value,
        projects: &Handles,
        sessions: &Handles,
        now: u64,
    ) -> ResultOf<Value> {
        self.sessions_with_state(profile, data, projects, sessions, None, now)
    }

    pub fn sessions_with_state(
        &mut self,
        profile: &Path,
        data: &Value,
        projects: &Handles,
        sessions: &Handles,
        local_state: Option<&mut Value>,
        now: u64,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or(INVALID)?;
        if matches!(
            action,
            "readControlState"
                | "dismissReference"
                | "reportDrafts"
                | "countInactive"
                | "removeEmpty"
                | "dismissNotice"
                | "archiveCompletedSubsessions"
                | "takeReturned"
                | "inspectClose"
                | "closeSession"
                | "inspectRestart"
                | "dismissRestartHint"
                | "cancelContinue"
        ) {
            return self.control_action(profile, data, sessions, now);
        }
        if action == "setPreparedOption" {
            return local::set_prepared_option(data, local_state);
        }
        if action == "discard" {
            return local::discard_prepared(data, local_state);
        }
        match action {
            "list" => fields(data, &["page"])?,
            "rename" => fields(data, &["handle", "title"])?,
            "markUnread" => fields(data, &["handle", "unread"])?,
            "pin" => fields(data, &["handle", "pinned", "scope"])?,
            "openLinked" => fields(data, &["sessionId"])?,
            "archive" => fields(data, &["handle", "subSessions"])?,
            "restore" => fields(data, &["handle"])?,
            "inspectArchive" => fields(data, &["handles"])?,
            "inspectDelete" => fields(data, &["handles"])?,
            "delete" => fields(data, &["handle", "removeWorktree"])?,
            "fork" => fields(data, &["handle", "worktree", "anchor"])?,
            "prepare" => fields(
                data,
                &[
                    "agentId",
                    "projectPath",
                    "parentHandle",
                    "options",
                    "provider",
                    "replace",
                ],
            )?,
            "createLocal" => fields(
                data,
                &[
                    "agentId",
                    "projectPath",
                    "parentHandle",
                    "title",
                    "options",
                    "provider",
                    "preparedHandle",
                ],
            )?,
            "linkChild" => fields(data, &["handle", "parentHandle"])?,
            _ => return Err(HOST),
        }
        let mut store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        if action == "list" {
            return self.archived_page(&directory, data, &store.value, sessions);
        }
        if action == "inspectArchive" {
            check_host_pending_state(profile)?;
            return inspect_archive(profile, &directory, &store.value, data, sessions);
        }
        if action == "inspectDelete" {
            return delete::inspect_delete(
                profile,
                &directory,
                &records,
                &store.value,
                data,
                sessions,
                &self.archived_sessions,
            );
        }
        if action == "delete" {
            return delete::delete_session(
                self, profile, &directory, &records, &mut store, data, sessions,
            );
        }
        if action == "fork" {
            return fork::fork_session(
                self, profile, &directory, &records, &mut store, data, sessions, now,
            );
        }
        if action == "prepare" {
            return local::prepare_local(
                self,
                profile,
                &directory,
                &owners.projects,
                data,
                projects,
                sessions,
                local_state,
                now,
            );
        }
        if action == "createLocal" {
            return local::create_local(
                self,
                profile,
                &directory,
                &owners.projects,
                &mut store,
                data,
                projects,
                sessions,
                local_state,
                None,
                None,
                now,
            );
        }
        if action == "linkChild" {
            return local::link_child(
                self,
                profile,
                &directory,
                &owners.projects,
                &mut store,
                data,
                sessions,
            );
        }
        if action == "openLinked" {
            let id = data["sessionId"]
                .as_str()
                .and_then(parse_entry_id)
                .ok_or(INVALID)?;
            let (_, handle) = sessions.iter().find(|(key, _)| key == id).ok_or(HOST)?;
            let record = directory.records.get(id).ok_or("not_found")?;
            if record.archived_at.is_some() {
                return Err(HOST);
            }
            if record.origin != SessionOrigin::User && linkable_session(record) {
                return Err(HOST);
            }
            let summary = directory.project(record, handle)?;
            return Ok(json!({"action":action, "session":summary}));
        }
        check_host_pending_state(profile)?;
        let handle = text(&data["handle"], 64)?;
        let (key, archived_at) = if action == "restore" {
            if let Some((key, at)) = self
                .archived_sessions
                .iter()
                .find(|(_, (_, h))| h == handle)
                .map(|(key, (at, _))| (key.clone(), *at))
            {
                if sessions
                    .iter()
                    .any(|(id, h)| h == handle && id.as_str() != key.as_str())
                {
                    return Err("conflict");
                }
                (key, Some(at))
            } else if sessions.iter().any(|(_, h)| h == handle) {
                return Err("conflict");
            } else {
                return Err(HOST);
            }
        } else {
            match lookup(sessions, &data["handle"]) {
                Ok(key) => (key.to_owned(), None),
                Err("not_found") if self.archived_sessions.values().any(|(_, h)| h == handle) => {
                    return Err("conflict");
                }
                Err(err) => return Err(err),
            }
        };
        let Some(&record) = directory.records.get(key.as_str()) else {
            if action == "restore" {
                self.archived_sessions.remove(&key);
            }
            return Err("not_found");
        };
        if record.archived_at != archived_at {
            if action == "restore" {
                self.archived_sessions.remove(&key);
            }
            return Err("conflict");
        }
        if action == "restore"
            && record.origin == SessionOrigin::User
            && linkable_session(record)
            && is_listed_session(record, &directory.records)
            && record
                .parent_id
                .as_deref()
                .and_then(|pid| directory.records.get(pid))
                .is_some_and(|parent| is_archived_session(parent, &directory.records))
        {
            return Err(HOST);
        }
        let before = directory.project(record, handle)?;
        let row = store.value["sessions"]
            .as_array_mut()
            .ok_or(HOST)?
            .iter_mut()
            .find(|r| r["id"] == key)
            .ok_or("not_found")?;
        let mut result = json!({"action":action});
        match action {
            "rename" => {
                let title = match data.get("title").ok_or(INVALID)? {
                    Value::Null => None,
                    title => {
                        let value = text(title, 200)?
                            .split_whitespace()
                            .collect::<Vec<_>>()
                            .join(" ");
                        if value.is_empty() {
                            return Err(INVALID);
                        }
                        Some(json!(value))
                    }
                };
                if needs_upstream(row) {
                    return Err(HOST);
                }
                set_optional(row, "customTitle", title);
            }
            "pin" => {
                if record.parent_id.is_some() {
                    return Err(RESTRICTED);
                }
                let pinned = data["pinned"].as_bool().ok_or(INVALID)?;
                let scoped = match data.get("scope") {
                    None => false,
                    Some(Value::String(s))
                        if pinned && matches!(s.as_str(), "global" | "project") =>
                    {
                        s == "project" && before["scratch"] != true
                    }
                    _ => return Err(INVALID),
                };
                if !pinned {
                    forget(row, "pinnedAt");
                    forget(row, "pinScope");
                } else if record.pinned_at.is_none()
                    || (record.pin_scope == Some(PinScope::Project)) != scoped
                    || record.pin_scope == Some(PinScope::Sidebar)
                {
                    row["pinnedAt"] = json!(now);
                    set_optional(row, "pinScope", scoped.then(|| json!("project")));
                }
            }
            "markUnread" => {
                let unread = data["unread"].as_bool().ok_or(INVALID)?;
                if unread {
                    row["manualUnread"] = json!(true);
                    row["lastViewedAt"] = json!(0);
                } else {
                    forget(row, "manualUnread");
                    if !(record.manual_unread && before["unread"] == false)
                        && record
                            .last_viewed_at
                            .is_some_and(|ts| ts < record.updated_at)
                    {
                        row["lastViewedAt"] = json!(record.updated_at);
                    }
                }
            }
            "archive" | "restore" => {
                if data.get("subSessions").is_some_and(|v| !v.is_boolean()) {
                    return Err(INVALID);
                }
                if before["permissionCount"] != 0 {
                    return Err("session_busy");
                }
                if directory
                    .records
                    .values()
                    .any(|s| s.parent_id.as_deref() == Some(&key))
                {
                    return Err(HOST);
                }
                check_lifecycle(profile, row)?;
                if has_folder_question(profile, &key)? {
                    return Err(HOST);
                }
                if action == "archive" {
                    if !row["draftedOn"].is_null()
                        || crate::desktop::drafts::has_session_draft(profile, &key)?
                    {
                        return Err(HOST);
                    }
                    for k in ["pinnedAt", "pinScope", "autoArchived", "leftSubSessions"] {
                        forget(row, k);
                    }
                    row["archivedAt"] = json!(now);
                } else {
                    let mut failed = false;
                    if before["scratch"] != true {
                        let Some(owner) = projects::owning_project(record, &owners.projects) else {
                            return Err(HOST);
                        };
                        if record.project_owner.is_some()
                            || owner.archived_at.is_some()
                            || path_key(&owner.path, HOST_IS_WINDOWS)
                                != path_key(&record.project_path, HOST_IS_WINDOWS)
                        {
                            return Err(HOST);
                        }
                        let project =
                            projects::live_project(&owners.projects, projects, &owner.path)?;
                        failed = project["missing"] == true;
                        result["project"] = project;
                    }
                    result["projectFailed"] = json!(failed);
                    forget(row, "archivedAt");
                    forget(row, "autoArchived");
                    row["unarchivedAt"] = json!(now);
                }
            }
            _ => unreachable!(),
        }
        // Project the same record that will be written; never expose private
        // session fields or a guessed acknowledgement to the desktop.
        let updated = parse_sessions_file(&json!({"version":1,"sessions":[row]}))?
            .pop()
            .ok_or(HOST)?;
        result["session"] = directory.project(&updated, handle)?;
        if action == "markUnread"
            && result["session"]["permissionCount"] == 0
            && result["session"]["unread"] != data["unread"]
        {
            return Err("conflict");
        }
        store.save()?;
        if action == "archive" {
            self.archived_sessions.insert(key, (now, handle.to_owned()));
        } else {
            self.archived_sessions.remove(&key);
        }
        Ok(result)
    }

    pub fn claim_prepared(local_state: &mut Value, target: &Value) -> ResultOf<Option<Value>> {
        local::claim_prepared(local_state, target)
    }
}

impl Management {
    pub fn open_running_job(
        &self,
        profile: &Path,
        session: &str,
        sessions: &Handles,
    ) -> ResultOf<Value> {
        let store = Index::sessions(profile)?;
        let rows = parse_sessions_file(&store.value)?;
        let record = rows
            .iter()
            .find(|row| row.id == session)
            .ok_or("not_found")?;
        if !matches!(record.origin, SessionOrigin::Task | SessionOrigin::Routine)
            || record.archived_at.is_some()
            || record.has_side
            || !linkable_session(record)
        {
            return Err(RESTRICTED);
        }
        let handle = match sessions.iter().find(|(id, _)| id == session) {
            Some((_, handle)) => handle.clone(),
            None => mint_exclusive_handle(sessions, &self.archived_sessions)?,
        };
        let raw = store.value["sessions"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["id"] == session))
            .ok_or(HOST)?;
        let entry = CatalogEntry {
            record,
            scratch: record.scratch,
            raw_parent_id: None,
            resolved_parent_id: None,
        };
        let mut summary =
            project_session_summary(&entry, &handle, &HashMap::new(), &HashSet::new());
        summary["origin"] = raw["origin"].clone();
        summary["taskId"] = raw["task"]["taskId"].clone();
        summary["stepName"] = raw["task"]["stepName"].clone();
        summary["routineId"] = raw["routine"]["routineId"].clone();
        summary["status"] = json!("running");
        Ok(json!({"action":"openLinked","session":summary}))
    }

    /// Only consume the scheduler's retention plan. A stale or edited run
    /// must not delete a user conversation, another routine or a child.
    pub fn trim_routine_sessions(
        &mut self,
        profile: &Path,
        routine: &str,
        ids: &[String],
    ) -> ResultOf<Vec<String>> {
        let mut store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let mut conn = db::open_threads_write(profile)?.ok_or(HOST)?;
        let rows = store.value["sessions"].as_array_mut().ok_or(HOST)?;
        let selected: HashSet<_> = ids.iter().map(String::as_str).collect();
        if selected.len() != ids.len() || routine.is_empty() {
            return Err(INVALID);
        }
        // Only direct, run-bound children belong to this cleanup. Never cascade
        // through an arbitrary parent link supplied by a saved transcript.
        let mut all = ids.to_vec();
        for record in &records {
            if record
                .parent_id
                .as_deref()
                .is_some_and(|id| selected.contains(id))
            {
                all.push(record.id.clone());
            }
        }
        let expanded: HashSet<_> = all.iter().map(String::as_str).collect();
        for record in &records {
            if !expanded.contains(record.id.as_str()) {
                if record
                    .parent_id
                    .as_deref()
                    .is_some_and(|id| expanded.contains(id))
                {
                    return Err(RESTRICTED);
                }
                continue;
            }
            if record.origin != SessionOrigin::Routine
                || record.has_side
                || !record.waiting_decisions.is_empty()
            {
                return Err(RESTRICTED);
            }
            let row = rows.iter().find(|r| r["id"] == record.id).ok_or(HOST)?;
            if row["routine"]["routineId"] != routine
                || !row["worktree"].is_null()
                || row["routine"]["runId"].as_str().is_none_or(str::is_empty)
            {
                return Err(RESTRICTED);
            }
            let root = match record.parent_id.as_deref() {
                Some(parent)
                    if selected.contains(parent)
                        && row["routine"]["parentSessionId"] == parent
                        && row["routine"]["allowSubsessions"] == false
                        && !selected.contains(record.id.as_str()) =>
                {
                    parent
                }
                None if selected.contains(record.id.as_str()) => record.id.as_str(),
                _ => return Err(RESTRICTED),
            };
            let linked:bool=conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM routine_runs WHERE routine_id=?1 AND run_id=?2 AND session_id=?3 AND status NOT IN ('queued','starting','running','waiting'))",
                rusqlite::params![routine,row["routine"]["runId"].as_str(),root], |r|r.get(0)).map_err(|_|HOST)?;
            if !linked {
                return Err(RESTRICTED);
            }
            db::check_thread_row_idle(&conn, &record.id)?;
        }
        if rows
            .iter()
            .filter(|row| row["id"].as_str().is_some_and(|id| expanded.contains(id)))
            .count()
            != all.len()
            || db::has_sent_attachment_refs(profile, &conn, &all)?
        {
            return Err(RESTRICTED);
        }
        rows.retain(|row| row["id"].as_str().is_none_or(|id| !expanded.contains(id)));
        store.save()?;
        db::remove_threads(profile, &mut conn, &all)?;
        for id in &all {
            self.archived_sessions.remove(id);
            crate::desktop::drafts::purge_session(profile, id).map_err(|_| FAILED)?;
        }
        Ok(all)
    }

    /// Job identity is supplied by the scheduler, never by a desktop request.
    pub fn create_job(
        &self,
        profile: &Path,
        data: &Value,
        projects: &Handles,
        sessions: &Handles,
        job: turn::JobOrigin<'_>,
        now: u64,
    ) -> ResultOf<String> {
        job.validate()?;
        if data.get("parentHandle").is_some() || data.get("provider").is_some() {
            return Err(RESTRICTED);
        }
        let mut store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        let result = local::create_local(
            self,
            profile,
            &directory,
            &owners.projects,
            &mut store,
            data,
            projects,
            sessions,
            None,
            None,
            Some(job),
            now,
        )?;
        result["session"]["id"]
            .as_str()
            .map(str::to_owned)
            .ok_or(FAILED)
    }

    // Only the native broker can supply a checkout. The wire request cannot
    // override the path, branch, or commit returned by the worktree manager.
    pub fn create_in_worktree(
        &self,
        profile: &Path,
        data: &Value,
        projects: &Handles,
        sessions: &Handles,
        checkout: &crate::desktop::worktrees::CreatedWorktree,
        now: u64,
    ) -> ResultOf<Value> {
        let project = data["projectPath"].as_str().ok_or(INVALID)?;
        if data.get("parentHandle").is_some() || !projects.iter().any(|(p, _)| p == project) {
            return Err(RESTRICTED);
        }
        let mut store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        local::create_local(
            self,
            profile,
            &directory,
            &owners.projects,
            &mut store,
            data,
            projects,
            sessions,
            None,
            Some(checkout),
            None,
            now,
        )
    }
}

// A cold Codex thread with an upstream id has to be renamed or archived
// through its app-server, including previous owners after a handoff.
fn needs_upstream(row: &Value) -> bool {
    std::iter::once(row)
        .chain(row["earlier"].as_array().into_iter().flatten())
        .any(|owner| {
            owner["agentId"]
                .as_str()
                .is_some_and(|agent| agent.split('~').next() == Some("codex"))
                && owner["acpSessionId"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty())
        })
}

fn references(value: &Value, id: &str) -> bool {
    match value {
        Value::String(s) => s == id,
        Value::Array(a) => a.iter().any(|v| references(v, id)),
        Value::Object(m) => m.contains_key(id) || m.values().any(|v| references(v, id)),
        _ => false,
    }
}

fn check_lifecycle(profile: &Path, row: &Value) -> ResultOf<()> {
    if needs_upstream(row)
        || [
            "interrupted",
            "worktree",
            "carry",
            "leftSubSessions",
            "promptPrefix",
            "promptPrefixSnapshot",
            "autoArchived",
            "continueAt",
            "lastRequestReport",
            "pendingInterSession",
        ]
        .iter()
        .any(|name| !row[*name].is_null())
    {
        return Err(HOST);
    }
    if !row["queue"].is_null() && !row["queue"].as_array().is_some_and(Vec::is_empty) {
        return Err("session_busy");
    }
    if let Some(inbox) =
        read_safe_json(profile, &["state", "agent-inbox.json"], MAX_AUX_JSON_BYTES)?
        && references(&inbox, row["id"].as_str().ok_or(HOST)?)
    {
        return Err(HOST);
    }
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
    if let Some((path, meta)) = db_entry {
        if !meta.is_file() {
            return Err("host_start_failed");
        }
        let _guard = open_safe_regular_file(&path, &meta)?;
        let conn = super::super::super::read_database(&path)?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|_| HOST)?;
        let user_version: i64 = conn
            .query_row("PRAGMA user_version", params![], |r| r.get(0))
            .map_err(|_| HOST)?;
        if user_version != THREAD_DB_SCHEMA_VERSION {
            return Err(HOST);
        }
        let raw = conn.query_row("SELECT session_json FROM threads WHERE session_id=?1 AND length(CAST(session_json AS BLOB)) <= 4194304", [row["id"].as_str().ok_or(HOST)?], |r| r.get::<_, String>(0)).map_err(|_| HOST)?;
        let state: Value = serde_json::from_str(&raw).map_err(|_| HOST)?;
        if !state.is_object() || !state["sideChat"].is_null() || !state["swarm"].is_null() {
            return Err(HOST);
        }
        for queue in [&state["queue"], &state["pendingInterSession"]] {
            if !queue.is_null() && !queue.as_array().is_some_and(Vec::is_empty) {
                return Err("session_busy");
            }
        }
    } else if wal_entry.is_some() || shm_entry.is_some() || journal_entry.is_some() {
        return Err(HOST);
    }
    Ok(())
}

fn inspect_archive(
    profile: &Path,
    directory: &Directory,
    store: &Value,
    data: &Value,
    handles: &Handles,
) -> ResultOf<Value> {
    let requested = data["handles"]
        .as_array()
        .filter(|a| (1..=100).contains(&a.len()))
        .ok_or(INVALID)?;
    let raw_rows = store["sessions"].as_array().ok_or(HOST)?;
    let mut kept = Vec::new();
    let mut picked = HashSet::new();
    for handle in requested {
        text(handle, 64)?;
        if let Ok(key) = lookup(handles, handle)
            && let Some(row) = directory.records.get(key)
            && row.archived_at.is_none()
        {
            if !directory.listed(row) {
                return Err(HOST);
            }
            if picked.insert(key) {
                if directory.waiting.get(key).copied().unwrap_or(0) > 0
                    || row.has_pending_carry
                    || has_folder_question(profile, key)?
                {
                    return Err(HOST);
                }
                let raw = raw_rows.iter().find(|r| r["id"] == key).ok_or(HOST)?;
                if !raw["interrupted"].is_null()
                    || (!raw["queue"].is_null()
                        && !raw["queue"].as_array().is_some_and(Vec::is_empty))
                    || (!raw["pendingInterSession"].is_null()
                        && !raw["pendingInterSession"]
                            .as_array()
                            .is_some_and(Vec::is_empty))
                {
                    return Err(HOST);
                }
                kept.push(handle);
            }
        }
    }
    if kept.is_empty() {
        return Err("not_found");
    }
    // A descendant may belong to an agent-owned tree with private work.
    if directory
        .records
        .values()
        .any(|row| row.parent_id.as_deref().is_some_and(|p| picked.contains(p)))
    {
        return Err(HOST);
    }
    Ok(
        json!({"action":"inspectArchive","handles":kept,"subSessionCount":0,
        "runningWork":{"items":[],"unverified":false}}),
    )
}
