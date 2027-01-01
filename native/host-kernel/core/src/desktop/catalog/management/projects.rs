use super::*;
use crate::desktop::git;

mod folder_change;
mod groups;
mod mcp;
mod metadata;
mod remove;
mod repositories;
mod skills;
mod worktree;

#[cfg(test)]
mod tests;

fn key(s: &str) -> String {
    path_key(s, HOST_IS_WINDOWS)
}

pub(super) fn owning_project<'a>(
    record: &SessionRecord,
    projects: &'a [ProjectRecord],
) -> Option<&'a ProjectRecord> {
    let folder_key = key(&record.project_path);
    let starter = record.project_owner.as_deref().and_then(|owner| {
        let owner_key = key(owner);
        projects.iter().find(|p| key(&p.path) == owner_key)
    });
    if let Some(project) = starter
        && (key(&project.path) == folder_key
            || project.folders.iter().any(|f| key(f) == folder_key))
    {
        return Some(project);
    }
    projects
        .iter()
        .find(|p| key(&p.path) == folder_key)
        .or_else(|| {
            projects
                .iter()
                .find(|p| p.folders.iter().any(|f| key(f) == folder_key))
        })
        .or(starter)
}

fn authorize_project(
    handles: &Handles,
    records: &[ProjectRecord],
    handle: &Value,
) -> ResultOf<usize> {
    let path = lookup(handles, handle).map_err(|e| {
        if e == "not_found" {
            "project_unavailable"
        } else {
            e
        }
    })?;
    active(records, path)
}

fn name(path: &str) -> &str {
    Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_else(|| {
            let trimmed = path.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() { path } else { trimmed }
        })
}

fn active(records: &[ProjectRecord], path: &str) -> ResultOf<usize> {
    records
        .iter()
        .position(|r| r.path == path && r.archived_at.is_none())
        .ok_or("project_unavailable")
}

pub(super) fn live_project(
    records: &[ProjectRecord],
    handles: &Handles,
    path: &str,
) -> ResultOf<Value> {
    let (_, handle) = handles
        .iter()
        .find(|(base, _)| base == path)
        .ok_or("project_unavailable")?;
    let record = &records[active(records, path)?];
    let missing = !is_existing_dir(path);
    Ok(
        json!({"path":path,"handle":handle,"name":record.name,"missing":missing,
        "pinnedAt":record.pinned_at,"git":project_has_git(record,missing,HOST_IS_WINDOWS)}),
    )
}

fn canonical(profile: &Path, value: &Value) -> ResultOf<String> {
    let raw = text(value, MAX_PATH_UTF16)?;
    if !Path::new(raw).is_absolute() {
        return Err(INVALID);
    }
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Err(RESTRICTED);
    }
    let real = fs::canonicalize(raw).map_err(|_| "project_unavailable")?;
    if !real.is_dir() {
        return Err("project_unavailable");
    }
    let path = real.to_str().ok_or(INVALID)?;
    #[cfg(windows)]
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if !Path::new(path).is_absolute() || has_control_char(path) {
        return Err(INVALID);
    }
    let settings = load_scratch_settings(profile)?;
    if !settings.session_subdirs
        && settings.custom_root.is_some_and(|root| {
            resolve_root_variants(Path::new(&root), HOST_IS_WINDOWS).contains(&key(path))
        })
    {
        return Err(RESTRICTED);
    }
    if resolve_root_variants(&profile.join("bots"), HOST_IS_WINDOWS)
        .iter()
        .any(|root| is_in_bots_root(path, root, HOST_IS_WINDOWS))
    {
        return Err(RESTRICTED);
    }
    Ok(path.to_owned())
}

fn set_group(row: &mut Value, group: &Value, groups: &[Value]) -> ResultOf<()> {
    if !group.is_null() && !groups.iter().any(|g| g["id"] == *group) {
        return Err(if group.is_string() {
            "not_found"
        } else {
            INVALID
        });
    }
    set_optional(row, "groupId", (!group.is_null()).then(|| group.clone()));
    Ok(())
}

fn move_project(rows: &mut [Value], index: usize, before: Option<usize>) -> ResultOf<()> {
    if before == Some(index) {
        return Err(INVALID);
    }
    let mut order = ordered(rows);
    order.retain(|&i| i != index);
    let at = order
        .iter()
        .position(|&i| Some(i) == before)
        .unwrap_or(order.len());
    order.insert(at, index);
    for (place, i) in order.into_iter().enumerate() {
        rows[i]["order"] = json!(place);
    }
    Ok(())
}

fn ordered(rows: &[Value]) -> Vec<usize> {
    let mut order: Vec<_> = (0..rows.len()).collect();
    if rows.iter().any(|r| r["order"].is_u64()) {
        order.sort_by(|&a, &b| {
            rows[a]["order"]
                .as_u64()
                .unwrap_or(u64::MAX)
                .cmp(&rows[b]["order"].as_u64().unwrap_or(u64::MAX))
                .then_with(|| {
                    rows[a]["addedAt"]
                        .as_f64()
                        .partial_cmp(&rows[b]["addedAt"].as_f64())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
    } else {
        order.sort_by(|&a, &b| {
            rows[b]["lastOpenedAt"]
                .as_f64()
                .partial_cmp(&rows[a]["lastOpenedAt"].as_f64())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    order
}

fn open_project(
    profile: &Path,
    data: &Value,
    store: &mut Value,
    records: &[ProjectRecord],
    now: u64,
) -> ResultOf<String> {
    fields(
        data,
        if data["action"] == "checkOpen" {
            &["path"]
        } else {
            &["path", "asNew"]
        },
    )?;
    if data.get("asNew").is_some_and(|v| !v.is_boolean()) {
        return Err(INVALID);
    }
    let path = canonical(profile, &data["path"])?;
    let target = key(&path);
    // When opening an extra folder of an existing project without `asNew`,
    // open the owning project directly when its primary folder still exists.
    if data["asNew"] != true
        && let Some((owner_idx, owner)) = records
            .iter()
            .enumerate()
            .find(|(_, r)| r.folders.iter().any(|f| key(f) == target))
    {
        if data["action"] == "checkOpen" {
            return Ok(owner.path.clone());
        }
        if !is_existing_dir(&owner.path) {
            return Err("project_unavailable");
        }
        let rows = store["projects"].as_array_mut().ok_or(FAILED)?;
        rows[owner_idx]["lastOpenedAt"] = json!(now);
        forget(&mut rows[owner_idx], "archivedAt");
        return Ok(owner.path.clone());
    }
    if data["action"] == "checkOpen" {
        return Ok(path);
    }
    let rows = store["projects"].as_array_mut().ok_or(FAILED)?;
    if let Some(i) = records.iter().position(|r| key(&r.path) == target) {
        rows[i]["lastOpenedAt"] = json!(now);
        forget(&mut rows[i], "archivedAt");
        return Ok(records[i].path.clone());
    }
    let mut row = json!({"path":path,"name":name(&path),"addedAt":now,"lastOpenedAt":now});
    if let Some(last) = records.iter().filter_map(|r| r.order).max() {
        row["order"] = json!(last.checked_add(1).ok_or(FAILED)?);
    }
    rows.push(row);
    Ok(path)
}

fn update_project(
    profile: &Path,
    row: &mut Value,
    data: &Value,
    groups: &[Value],
) -> ResultOf<Option<String>> {
    fields(
        data,
        &[
            "handle",
            "name",
            "groupId",
            "folders",
            "icon",
            "ignoreRepositories",
        ],
    )?;
    if data.as_object().ok_or(INVALID)?.len() <= 2 {
        return Err(INVALID);
    }
    let path = row["path"].as_str().ok_or(FAILED)?.to_owned();
    let validated_icon = match data.get("icon") {
        Some(icon) => Some(repositories::validate_icon_input(icon)?),
        None => None,
    };
    if let Some(value) = data.get("name") {
        let input = if value.is_null() {
            ""
        } else {
            value.as_str().ok_or(INVALID)?
        };
        let trimmed = input.trim();
        if has_control_char(input) || utf16_len(trimmed) > 200 {
            return Err(INVALID);
        }
        let default = name(&path);
        let custom = !trimmed.is_empty() && trimmed != default;
        row["name"] = json!(if custom { trimmed } else { default });
        set_optional(row, "customName", custom.then(|| json!(true)));
    }
    if let Some(group) = data.get("groupId") {
        set_group(row, group, groups)?;
    }
    if let Some(folders) = data.get("folders") {
        let folders = folders
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= MAX_PROJECT_FOLDERS)
            .ok_or(INVALID)?;
        let mut seen = HashSet::from([key(&path)]);
        let mut extra = vec![];
        for raw in folders {
            let folder = text(raw, MAX_PATH_UTF16)?;
            if seen.contains(&key(folder)) {
                continue;
            }
            let existing_missing = row["folders"]
                .as_array()
                .and_then(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .find(|stored| key(stored) == key(folder))
                })
                .filter(|stored| !is_existing_dir(stored));
            let canonical = if let Some(stored) = existing_missing {
                stored.to_owned()
            } else {
                canonical(profile, raw)?
            };
            if !seen.insert(key(&canonical)) || seen.len() > MAX_PROJECT_FOLDERS {
                return Err(INVALID);
            }
            extra.push(canonical);
        }
        set_optional(row, "folders", (!extra.is_empty()).then(|| json!(extra)));
        if let Some(remembered) = row
            .get("rememberedRepositories")
            .and_then(Value::as_array)
            .cloned()
        {
            let kept: Vec<Value> = remembered
                .into_iter()
                .filter(|entry| {
                    entry.as_str().is_some_and(|s| {
                        normalize_repository_path(s).is_some()
                            || (is_absolute_path(s, HOST_IS_WINDOWS)
                                && extra.iter().any(|f| is_inside(s, f, HOST_IS_WINDOWS)))
                    })
                })
                .collect();
            set_optional(
                row,
                "rememberedRepositories",
                (!kept.is_empty()).then(|| json!(kept)),
            );
        }
    }
    if let Some(ignore) = data.get("ignoreRepositories") {
        let values = ignore
            .as_array()
            .filter(|a| a.len() <= 128)
            .ok_or(INVALID)?;
        let mut paths = vec![];
        let mut seen = HashSet::new();
        for value in values {
            let item = normalize_repository_path(text(value, 4096)?).ok_or(INVALID)?;
            if seen.insert(key(&item)) {
                paths.push(item);
            }
        }
        set_optional(
            row,
            "ignoreRepositories",
            (!paths.is_empty()).then(|| json!(paths)),
        );
    }
    let mut old_image_icon = None;
    if let Some(next_icon) = validated_icon {
        if row["icon"]["kind"] == "image"
            && let Some(prev) = row["icon"]["value"].as_str()
        {
            old_image_icon = Some(prev.to_owned());
        }
        set_optional(row, "icon", next_icon);
    }
    Ok(old_image_icon)
}

impl Management {
    /// Rewrites a stored project or nested path after a completed `changeFolder` move.
    pub fn rewrite_moved_path(value: &str, from: &str, to: &str) -> Option<String> {
        let mv = folder_change::PathMove {
            from: from.to_owned(),
            to: to.to_owned(),
            is_windows: HOST_IS_WINDOWS,
        };
        folder_change::move_path(value, &mv)
    }

    pub fn projects(
        &mut self,
        profile: &Path,
        data: &Value,
        handles: &Handles,
        now: u64,
    ) -> ResultOf<Value> {
        self.projects_with_events(profile, data, handles, now)
            .map(|(reply, _)| reply)
    }

    pub fn projects_with_events(
        &mut self,
        profile: &Path,
        data: &Value,
        handles: &Handles,
        now: u64,
    ) -> ResultOf<(Value, Vec<Value>)> {
        let action = data["action"].as_str().ok_or(INVALID)?;
        if action == "folderChange" {
            return Ok((folder_change::read(profile, data)?, Vec::new()));
        }
        if action == "cancelFolderChange" {
            return Ok((folder_change::cancel(profile, data)?, Vec::new()));
        }
        if !matches!(
            action,
            "list" | "rescan" | "worktreeSettings" | "skills" | "mcp"
        ) {
            check_host_pending_state(profile)?;
        }
        let mut store = Index::projects(profile)?;
        let mut records = parse_projects_file(&store.value, HOST_IS_WINDOWS)?.projects;
        if action == "checkFolder" {
            return Ok((
                folder_change::check(profile, data, &records, handles)?,
                Vec::new(),
            ));
        }
        if action == "changeFolder" {
            return folder_change::change(self, profile, data, &store, &records, handles, now);
        }
        let mut groups = groups::load(&store.value)?;
        if action == "remove" {
            return remove::execute(self, profile, data, &mut store, &records, handles, groups);
        }
        let authorized = |field: &str| authorize_project(handles, &records, &data[field]);
        let mut result = json!({"action":action});
        let mut live = None;
        let mut refresh = None;
        let mut with_snapshot = true;
        let mut writing = !matches!(action, "list" | "rescan" | "worktreeSettings");
        let mut unused_icon: Option<String> = None;
        match action {
            "list" => fields(data, &[])?,
            "checkOpen" | "addProject" => {
                let path = open_project(profile, data, &mut store.value, &records, now)?;
                if action == "checkOpen" {
                    return Ok((json!({"action":action,"lost":null}), Vec::new()));
                }
                live = Some(path.clone());
                refresh = Some(path);
            }
            "touch" | "pin" => {
                let index = authorized("handle")?;
                let path = &records[index].path;
                let row = &mut store.value["projects"][index];
                if action == "touch" {
                    fields(data, &["handle"])?;
                    row["lastOpenedAt"] = json!(now);
                    result["path"] = json!(path);
                } else {
                    fields(data, &["handle", "pinned"])?;
                    let pinned = data["pinned"].as_bool().ok_or(INVALID)?;
                    if !pinned || row["pinnedAt"].is_null() || row["pinScope"] == "sidebar" {
                        forget(row, "pinScope");
                        set_optional(row, "pinnedAt", pinned.then(|| json!(now)));
                        groups::pin_entry(&mut store.value, path, pinned)?;
                    }
                    live = Some(path.clone());
                }
                with_snapshot = false;
            }
            "worktreeSettings" | "updateWorktreeSettings" => {
                let index = authorized("handle")?;
                let reply = worktree::settings(&mut store.value["projects"][index], data)?;
                if action == "updateWorktreeSettings" {
                    store.save()?;
                }
                return Ok((reply, Vec::new()));
            }
            "skills" | "toggleSkills" => {
                let reply = skills::execute(profile, data, &records, handles)?;
                return Ok((reply, Vec::new()));
            }
            "mcp" | "toggleMcp" | "allowMcpConfig" => {
                let reply = mcp::execute(profile, data, &records, handles)?;
                return Ok((reply, Vec::new()));
            }
            "update" | "rescan" => {
                let index = authorized("handle")?;
                if action == "update" {
                    unused_icon = update_project(
                        profile,
                        &mut store.value["projects"][index],
                        data,
                        &groups,
                    )?;
                } else {
                    fields(data, &["handle"])?;
                }
                let path = records[index].path.clone();
                live = Some(path.clone());
                refresh = Some(path);
            }
            "addRepository" => {
                let (path, repository_path, already_present, mutated) =
                    repositories::add_repository(data, &mut store.value, &records, handles)?;
                writing = mutated;
                result["path"] = json!(path);
                result["repositoryPath"] = json!(repository_path);
                result["alreadyPresent"] = json!(already_present);
                live = Some(path.clone());
                refresh = Some(path);
            }
            "move" => {
                fields(data, &["handle", "beforeHandle", "groupId"])?;
                let index = authorized("handle")?;
                if data.get("beforeHandle").is_none() && data.get("groupId").is_none() {
                    return Err(INVALID);
                }
                let before = (!data["beforeHandle"].is_null())
                    .then(|| authorized("beforeHandle"))
                    .transpose()?;
                let rows = store.value["projects"].as_array_mut().ok_or(FAILED)?;
                if let Some(group) = data.get("groupId") {
                    set_group(&mut rows[index], group, &groups)?;
                }
                move_project(rows, index, before)?;
            }
            "archiveCheck" | "archive" => {
                let index = authorized("handle")?;
                fields(
                    data,
                    if action == "archive" {
                        &["handle", "force"]
                    } else {
                        &["handle"]
                    },
                )?;
                if data.get("force").is_some_and(|v| !v.is_boolean()) {
                    return Err(INVALID);
                }
                let owner = &records[index];
                let mut sessions_store = Index::sessions(profile)?;
                let sessions = parse_sessions_file(&sessions_store.value)?;
                let by_id: HashMap<&str, &SessionRecord> =
                    sessions.iter().map(|s| (s.id.as_str(), s)).collect();
                if by_id.len() != sessions.len() {
                    return Err(FAILED);
                }
                let raw_sessions = sessions_store.value["sessions"].as_array().ok_or(FAILED)?;
                let raw_by_id: HashMap<&str, &Value> = raw_sessions
                    .iter()
                    .filter_map(|r| Some((r["id"].as_str()?, r)))
                    .collect();
                let scratch = ScratchContext::build(
                    profile,
                    &load_scratch_settings(profile)?,
                    &records,
                    &sessions,
                    HOST_IS_WINDOWS,
                );
                let owner_key = key(&owner.path);
                let folder_keys: HashSet<String> = std::iter::once(owner_key.clone())
                    .chain(owner.folders.iter().map(|f| key(f)))
                    .collect();
                let belongs_to_owner = |s: &SessionRecord| {
                    if scratch.is_scratch_record(s, &by_id, HOST_IS_WINDOWS) {
                        return false;
                    }
                    if let Some(proj) = owning_project(s, &records) {
                        return key(&proj.path) == owner_key;
                    }
                    folder_keys.contains(&key(&s.project_path))
                        || s.project_owner
                            .as_deref()
                            .is_some_and(|o| key(o) == owner_key)
                };
                let active_owned: Vec<&SessionRecord> = sessions
                    .iter()
                    .filter(|s| {
                        !is_archived_session(s, &by_id)
                            && (belongs_to_owner(s)
                                || belongs_to_owner(metadata::resolve_root(s, &by_id)))
                    })
                    .collect();
                let running_owned = active_owned
                    .iter()
                    .filter(|s| {
                        !s.waiting_decisions.is_empty()
                            || raw_by_id.get(s.id.as_str()).is_some_and(|r| {
                                !r["interrupted"].is_null()
                                    || (!r["queue"].is_null()
                                        && !r["queue"].as_array().is_some_and(Vec::is_empty))
                                    || (!r["pendingInterSession"].is_null()
                                        && !r["pendingInterSession"]
                                            .as_array()
                                            .is_some_and(Vec::is_empty))
                            })
                    })
                    .count();
                if action == "archiveCheck" {
                    return Ok((
                        json!({
                            "action": action,
                            "path": owner.path,
                            "activeSessions": active_owned.iter()
                                .map(|s| metadata::resolve_root(s, &by_id).id.as_str())
                                .collect::<HashSet<_>>().len(),
                            "runningSessions": running_owned,
                            "runningWorkCount": running_owned,
                            "needsConfirm": !active_owned.is_empty(),
                        }),
                        Vec::new(),
                    ));
                }
                if running_owned > 0 {
                    return Err("session_busy");
                }
                let archive_session_ids: HashSet<String> =
                    active_owned.iter().map(|s| s.id.clone()).collect();
                let owned_ids: Vec<&str> = sessions
                    .iter()
                    .filter(|s| {
                        belongs_to_owner(s) || belongs_to_owner(metadata::resolve_root(s, &by_id))
                    })
                    .map(|s| s.id.as_str())
                    .collect();
                for sid in &owned_ids {
                    let _ = crate::desktop::drafts::has_session_draft(profile, sid)?;
                }
                if !archive_session_ids.is_empty() {
                    if let Some(arr) = sessions_store.value["sessions"].as_array_mut() {
                        for row in arr.iter_mut() {
                            if row["id"]
                                .as_str()
                                .is_some_and(|id| archive_session_ids.contains(id))
                            {
                                for k in [
                                    "pinnedAt",
                                    "pinScope",
                                    "autoArchived",
                                    "leftSubSessions",
                                    "draftedOn",
                                ] {
                                    forget(row, k);
                                }
                                row["archivedAt"] = json!(now);
                            }
                        }
                    }
                    sessions_store.save()?;
                }
                for sid in &owned_ids {
                    let _ = crate::desktop::drafts::purge_session(profile, sid);
                }
                let row = &mut store.value["projects"][index];
                row["archivedAt"] = json!(now);
                forget(row, "pinnedAt");
                forget(row, "pinScope");
                groups::pin_entry(&mut store.value, &owner.path, false)?;
                result["archivedPath"] = json!(owner.path);
            }
            "unarchive" => {
                fields(data, &["handle"])?;
                let handle = text(&data["handle"], 64)?;
                let (path, at) = self
                    .archived_projects
                    .iter()
                    .find(|(_, (_, h))| h == handle)
                    .map(|(path, (at, _))| (path.clone(), *at))
                    .ok_or("project_unavailable")?;
                if handles.iter().any(|(p, _)| key(p) == key(&path)) {
                    self.archived_projects.remove(&path);
                    return Err("project_unavailable");
                }
                let Some(index) = records
                    .iter()
                    .position(|r| r.path == path && r.archived_at == Some(at as f64))
                else {
                    self.archived_projects.remove(&path);
                    return Err(if records.iter().any(|r| r.path == path) {
                        "conflict"
                    } else {
                        "project_unavailable"
                    });
                };
                let row = &mut store.value["projects"][index];
                forget(row, "archivedAt");
                row["lastOpenedAt"] = json!(now);
                live = Some(path);
            }
            _ => groups::apply(
                &mut store.value,
                &mut groups,
                data,
                &records,
                handles,
                now,
                &mut result,
            )?,
        }
        if writing {
            records = parse_projects_file(&store.value, HOST_IS_WINDOWS)?.projects;
        }
        if let Some(path) = live {
            result["project"] = if handles.iter().any(|(p, _)| *p == path) {
                live_project(&records, handles, &path)?
            } else if matches!(action, "addProject" | "unarchive") {
                let fresh = mint_exclusive_handle(handles, &self.archived_projects)?;
                live_project(&records, &[(path.clone(), fresh)], &path)?
            } else {
                return Err(RESTRICTED);
            };
        }
        let next_archives = if with_snapshot {
            Some(self.snapshot(
                profile,
                &store.value,
                &records,
                handles,
                groups,
                refresh.as_deref(),
                action == "list",
                &mut result,
            )?)
        } else {
            None
        };
        if writing {
            store.save()?;
            if let Some(icon_file) = unused_icon {
                let remaining = store.value["projects"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                repositories::remove_unused_image_icon(profile, &icon_file, remaining);
            }
        }
        if let Some(archive_handles) = next_archives {
            self.archived_projects = archive_handles;
        }
        Ok((result, Vec::new()))
    }
}
