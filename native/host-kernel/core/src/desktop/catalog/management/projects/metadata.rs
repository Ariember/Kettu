use super::*;

fn sort_mode(raw: &Value, pinned: bool) -> ResultOf<&str> {
    match raw.as_str() {
        _ if raw.is_null() => Ok(if pinned { "pin" } else { "activity" }),
        Some("pin") if pinned => Ok("pin"),
        Some(mode @ ("name" | "activity" | "created" | "custom")) => Ok(mode),
        _ => Err(FAILED),
    }
}

fn order(row: &mut Value, key: &str, raw: &Value) {
    if let Some(items) = raw.as_array() {
        let mut seen = HashSet::new();
        let ids: Vec<_> = items
            .iter()
            .filter_map(|v| text(v, 200).ok())
            .filter(|id| !id.contains(char::is_whitespace) && seen.insert(*id))
            .take(500)
            .collect();
        if !ids.is_empty() {
            row[key] = json!(ids);
        }
    }
}

fn project_meta(
    profile: &Path,
    record: &ProjectRecord,
    raw: &Value,
    groups: &HashSet<&str>,
    activity: Option<&u64>,
    scan: bool,
) -> ResultOf<Value> {
    let mut row = json!({"path":record.path,"name":record.name, "missing":!is_existing_dir(&record.path),
        "pinnedAt":record.pinned_at, "order":record.order, "sessionSort":sort_mode(&raw["sessionSort"],false)?});
    if raw["customName"] == true {
        row["customName"] = json!(true);
    }
    if let Some(id) = raw["groupId"].as_str().filter(|s| groups.contains(s)) {
        row["groupId"] = json!(id);
    }
    if let Some(at) = activity.filter(|&&ts| ts != 0) {
        row["lastActivityAt"] = json!(at);
    }
    order(&mut row, "sessionOrder", &raw["sessionOrder"]);
    let icon = &raw["icon"];
    if !icon.is_null() {
        let kind = icon["kind"].as_str().ok_or(FAILED)?;
        if !matches!(kind, "icon" | "emoji" | "image" | "preset") {
            return Err(FAILED);
        }
        let value = text(&icon["value"], 128).map_err(|_| FAILED)?;
        let mut wire = json!({"kind":kind,"value":value});
        if let Some(color) = icon["color"].as_str().filter(|c| utf16_len(c) <= 32) {
            wire["color"] = json!(color);
        }
        if kind == "image"
            && let Some(data_url) = repositories::hydrate_cached_image_data_url(profile, value)
        {
            wire["dataUrl"] = json!(data_url);
        }
        row["icon"] = wire;
    }
    if !record.folders.is_empty() {
        if record.folders.iter().any(|p| !Path::new(p).is_absolute()) {
            return Err(FAILED);
        }
        let folders: Vec<_> = std::iter::once(&record.path)
            .chain(&record.folders)
            .collect();
        let missing: Vec<_> = folders.iter().filter(|f| !is_existing_dir(f)).collect();
        row["folders"] = json!(folders);
        if !missing.is_empty() {
            row["missingFolders"] = json!(missing);
        }
    }
    if !record.ignore_repositories.is_empty() {
        row["ignoreRepositories"] = json!(
            record
                .ignore_repositories
                .iter()
                .take(128)
                .collect::<Vec<_>>()
        );
    }
    if scan {
        row["repositories"] = json!(git::project_repositories(
            &record.path,
            &record.folders,
            &record.ignore_repositories,
            &record.remembered_repositories
        ));
        let suggested = repositories::discover_workspace_suggestions(&record.path, &record.folders);
        if !suggested.is_empty() {
            row["suggestedFolders"] = Value::Array(suggested);
        }
    }
    let tree = &raw["worktree"];
    if matches!(
        tree["defaultWorkspace"].as_str(),
        Some("local" | "worktree")
    ) {
        row["worktreeDefault"] = tree["defaultWorkspace"].clone();
    }
    if tree["repositories"] == "all"
        || tree["repositories"].as_array().is_some_and(|a| {
            !a.is_empty()
                && a.len() <= MAX_PROJECT_FOLDERS
                && a.iter()
                    .all(|v| v.as_str().is_some_and(|s| Path::new(s).is_absolute()))
        })
    {
        row["worktreeRepositories"] = tree["repositories"].clone();
    }
    if tree["botsOnCurrentBranch"] == true {
        row["botsOnCurrentBranch"] = json!(true);
    }
    Ok(row)
}

pub(super) fn resolve_root<'a>(
    record: &'a SessionRecord,
    by_id: &HashMap<&'a str, &'a SessionRecord>,
) -> &'a SessionRecord {
    let mut current = record;
    let mut seen = HashSet::from([current.id.as_str()]);
    while current.origin == SessionOrigin::Subagent
        && let Some(pid) = current.parent_id.as_deref()
        && seen.insert(pid)
        && let Some(&parent) = by_id.get(pid)
    {
        current = parent;
    }
    current
}

impl Management {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn snapshot(
        &self,
        profile: &Path,
        store: &Value,
        records: &[ProjectRecord],
        handles: &Handles,
        groups: Vec<Value>,
        refresh: Option<&str>,
        scan_all: bool,
        result: &mut Value,
    ) -> ResultOf<HashMap<String, (u64, String)>> {
        self.snapshot_with_sessions(
            profile, store, records, handles, groups, refresh, scan_all, None, result,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn snapshot_with_sessions(
        &self,
        profile: &Path,
        store: &Value,
        records: &[ProjectRecord],
        handles: &Handles,
        groups: Vec<Value>,
        refresh: Option<&str>,
        scan_all: bool,
        sessions_override: Option<&Value>,
        result: &mut Value,
    ) -> ResultOf<HashMap<String, (u64, String)>> {
        let raw = store["projects"].as_array().ok_or(FAILED)?;
        let mut activity = HashMap::<String, u64>::new();
        let loaded_sessions;
        let sessions_value = match sessions_override {
            Some(value) => value,
            None => {
                loaded_sessions = Index::sessions(profile)?;
                &loaded_sessions.value
            }
        };
        let sessions = parse_sessions_file(sessions_value)?;
        let by_id: HashMap<&str, &SessionRecord> =
            sessions.iter().map(|s| (s.id.as_str(), s)).collect();
        if by_id.len() != sessions.len() {
            return Err(FAILED);
        }
        let raw_sessions = sessions_value["sessions"].as_array().ok_or(FAILED)?;
        let scratch = ScratchContext::build(
            profile,
            &load_scratch_settings(profile)?,
            records,
            &sessions,
            HOST_IS_WINDOWS,
        );
        for (idx, session) in sessions.iter().enumerate() {
            let root = resolve_root(session, &by_id);
            if root.has_side
                || matches!(
                    root.origin,
                    SessionOrigin::Routine | SessionOrigin::Task | SessionOrigin::BotMain
                )
            {
                continue;
            }
            if root.origin == SessionOrigin::BotWork {
                let raw_root = raw_sessions.iter().find(|r| r["id"] == root.id);
                let visible = raw_root
                    .and_then(|r| r.get("bot"))
                    .and_then(|b| b.get("visibility"))
                    .and_then(Value::as_str)
                    == Some("project");
                if !visible {
                    continue;
                }
            }
            if scratch.is_scratch_record(root, &by_id, HOST_IS_WINDOWS) {
                continue;
            }
            let interrupted_at = raw_sessions
                .get(idx)
                .and_then(|r| r.get("interrupted"))
                .and_then(|i| i.get("at"))
                .and_then(json_safe_nonneg_u64)
                .unwrap_or(0);
            let activity_at = session.updated_at.max(interrupted_at);
            if activity_at == 0 {
                continue;
            }
            let owner_path = owning_project(root, records)
                .map(|p| p.path.as_str())
                .unwrap_or(root.project_path.as_str());
            let time = activity.entry(key(owner_path)).or_default();
            *time = (*time).max(activity_at);
        }
        let ids = groups.iter().filter_map(|g| g["id"].as_str()).collect();
        let mut projects = vec![];
        let mut archived_rows: Vec<(u64, String, Value)> = vec![];
        let mut active = HashMap::new();
        let mut archive_handles = HashMap::new();
        for i in ordered(raw) {
            let record = &records[i];
            let path = &record.path;
            if record.archived_at.is_some() {
                let at = raw[i]["archivedAt"].as_u64().ok_or(FAILED)?;
                let handle = if let Some((saved_at, saved_handle)) =
                    self.archived_projects.get(path)
                    && *saved_at == at
                    && !handle_in_use(saved_handle, handles, &archive_handles, None)
                {
                    archive_handles.insert(path.clone(), (at, saved_handle.clone()));
                    saved_handle.clone()
                } else {
                    archived_handle_exclusive(&mut archive_handles, handles, path, at)?
                };
                archived_rows.push((
                    at,
                    record.name.clone(),
                    json!({"path":path,"name":record.name,"archivedAt":at,"missing":!is_existing_dir(path),"handle":handle}),
                ));
            } else {
                active.insert(key(path), path);
                projects.push(project_meta(
                    profile,
                    record,
                    &raw[i],
                    &ids,
                    activity.get(&key(path)),
                    scan_all || refresh == Some(path.as_str()),
                )?);
            }
        }
        archived_rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let archived: Vec<Value> = archived_rows.into_iter().map(|(_, _, row)| row).collect();
        let pinned = &store["noProjectPinnedAt"];
        if !pinned.is_null() && !pinned.is_u64() {
            return Err(FAILED);
        }
        let mut empty = json!({"pinnedAt":pinned, "sessionSort":sort_mode(&store["noProjectSessionSort"],false)?,
            "pinnedSessionSort":sort_mode(&store["pinnedSessionSort"],true)?});
        order(&mut empty, "sessionOrder", &store["noProjectSessionOrder"]);
        order(
            &mut empty,
            "pinnedSessionOrder",
            &store["pinnedSessionOrder"],
        );
        if let Some(values) = store["pinnedProjectOrder"].as_array() {
            let mut seen = HashSet::new();
            let paths: Vec<_> = values
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|path| {
                    if path == "no-project" {
                        Some(path)
                    } else {
                        active.get(&key(path)).map(|v| v.as_str())
                    }
                })
                .filter(|&path| seen.insert(path))
                .take(500)
                .collect();
            if !paths.is_empty() {
                empty["pinnedProjectOrder"] = json!(paths);
            }
        }
        result["projects"] = Value::Array(projects);
        result["noProject"] = empty;
        result["groups"] = Value::Array(groups.iter().map(groups::wire).collect());
        result["archivedProjects"] = Value::Array(archived);
        Ok(archive_handles)
    }
}
