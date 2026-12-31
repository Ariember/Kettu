//! Incremental updates of previously synchronized desktop preferences. Require
//! an exact baseline and hand concurrent edits to the full merge engine before
//! writing. Never use arbitrary settings keys supplied by the server.
use super::*;

const FIELDS: &[&str] = &[
    "general.language",
    "general.defaultAgent",
    "general.sendKey",
    "general.runningSend",
    "general.newSessionList",
    "general.confirmQuitWhileRunning",
    "general.background",
    "general.minimizeOnClose",
    "general.sessionTitles",
    "general.promptSuggestions",
    "general.replyCards",
    "general.localizeUpstreamTitles",
    "general.autoArchiveFinishedSessions",
    "appearance.theme",
    "appearance.textSize",
    "appearance.codeSize",
    "appearance.conversationWidth",
    "appearance.codeBlockWrap",
    "appearance.codeBlockExpand",
    "appearance.zoom",
    "appearance.sidebarHover",
    "appearance.sidebarAutoFollow",
    "appearance.closeSidePanelWithLastTab",
    "appearance.sidebarHidden",
    "appearance.effortGlow",
    "appearance.effortStyle",
    "appearance.effortTranslated",
    "appearance.modelLine",
    "appearance.newSessionGlow",
    "appearance.reduceMotion",
    "thread.restorePromptOnCancel",
    "thread.restoreAttachmentsOnCancel",
    "thread.guidedQuestions",
    "thread.autoExpandTools",
    "thread.autoExpandDepth",
    "thread.autoCollapseAfterTurn",
    "thread.outlineSummaries",
    "thread.promptCacheExpiryNotice",
    "thread.promptCacheDropNotice",
    "thread.autoHideFloatingBoard",
    "thread.thoughtExpand",
    "notifications.permission",
    "notifications.turnEnded",
    "notifications.error",
    "notifications.routines",
    "notifications.subSessions",
    "notifications.botWork",
    "notifications.updates",
    "notifications.planLimits",
    "notifications.sound",
    "notifications.soundTiming",
    "notifications.toastDuration",
    "notifications.sounds",
    "notifications.badge",
];
const GROUPS: &[&str] = &["general", "appearance", "notifications", "thread"];
const SPLIT: &str = "general.runningSend.choice";

pub(super) struct Changes {
    pub(super) patch: Value,
    pub(super) state: Value,
    pub(super) pulled: usize,
    pub(super) pushed: usize,
}

pub(super) fn portable(source: &Value) -> ResultOf<Value> {
    let mut out = json!({});
    for &key in FIELDS {
        let (section, field) = key.split_once('.').ok_or(NEEDS_HOST)?;
        let Some(value) = source[section].get(field) else {
            continue;
        };
        if key == "general.defaultAgent"
            && !value.is_null()
            && !value.as_str().is_some_and(|v| HARNESS_IDS.contains(&v))
        {
            return Err(NEEDS_HOST);
        }
        if key == "general.runningSend" {
            out[SPLIT] = value.clone();
            if value == "quickReply" {
                continue;
            }
        }
        out[key] = value.clone();
    }
    Ok(out)
}

fn validate_fields(group: &str, fields: &Value) -> ResultOf<()> {
    for (key, record) in fields.as_object().ok_or(NEEDS_HOST)? {
        if !key.split_once('.').is_some_and(|(s, _)| s == group)
            || (key != SPLIT && !FIELDS.contains(&key.as_str()))
            || record.get("value").is_none()
            || !record["deviceId"].as_str().is_some_and(|id| {
                !id.is_empty() && id.len() <= 256 && !id.contains(['\0', '\r', '\n'])
            })
            || record.as_object().is_none_or(|r| {
                r.keys().any(|field| {
                    !matches!(
                        field.as_str(),
                        "value" | "deviceId" | "updatedAt" | "lamport" | "merges"
                    )
                })
            })
            || json_safe_u64(&record["lamport"]).is_none()
            || json_safe_u64(&record["updatedAt"]).is_none()
        {
            return Err(NEEDS_HOST);
        }
    }
    Ok(())
}

pub(super) fn validate_state(state: &Value) -> ResultOf<()> {
    if state["version"] != STATE_FILE_VERSION
        || json_safe_u64(&state["lastSyncAt"]).is_none()
        || json_safe_u64(&state["lamport"]).is_none()
        || json_safe_u64(&state["cursor"]).is_none()
        || json_safe_u64(&state["vaultGeneration"]).is_none_or(|n| n == 0)
        || !state["conflicts"].as_array().is_some_and(Vec::is_empty)
        || !state["items"].as_object().is_some_and(Map::is_empty)
        || !state["stagedExecutables"]
            .as_object()
            .is_some_and(Map::is_empty)
    {
        return Err(NEEDS_HOST);
    }
    let groups = state["settingsGroups"].as_object().ok_or(NEEDS_HOST)?;
    if groups.is_empty() {
        return Err(NEEDS_HOST);
    }
    for (name, group) in groups {
        if !GROUPS.contains(&name.as_str())
            || !group["etag"].as_str().is_some_and(valid_etag)
            || json_safe_u64(&group["revision"]).is_none_or(|v| v == 0)
            || group["pendingUpload"] == true
            || !group["pendingApplyFields"].is_null()
            || !group["writtenChecksums"].is_null()
            || !group["pendingApplyReasons"].is_null()
            || group.get("remoteItemId").is_some_and(|id| id != name)
            || (!group["base"].is_null()
                && (group["base"]["etag"] != group["etag"]
                    || group["base"]["fields"] != group["fields"]))
        {
            return Err(NEEDS_HOST);
        }
        validate_fields(name, &group["fields"])?;
    }
    Ok(())
}

fn replace(group: &mut Value, version: Version, fields: Value) {
    group["etag"] = json!(version.etag);
    group["revision"] = json!(version.revision);
    group["base"] = json!({"etag":version.etag,"fields":fields});
    group["fields"] = fields;
}

pub(super) fn exchange(
    binding: &Binding,
    local: &Value,
    backend: &mut dyn Backend,
    now: u64,
    alive: impl Fn() -> bool,
) -> ResultOf<Changes> {
    let key = SettingsKey::new(&binding.key)?;
    let mut state = binding.state.clone();
    let generation = state["vaultGeneration"].as_u64().ok_or("storage")?;
    let cursor = state["cursor"].as_u64().ok_or("storage")?;
    let mut clock = state["lamport"].as_u64().ok_or("storage")?;
    let status = backend.status()?;
    if status["proRequired"] == true || status["enabled"] == false {
        return Err("account");
    }
    if status["vaultGeneration"] != generation {
        return Err("generation");
    }
    if !alive() {
        return Err("account");
    }
    let list = backend.list(cursor)?;
    if list["vaultGeneration"] != generation {
        return Err("generation");
    }
    let next = json_safe_u64(&list["nextCursor"])
        .filter(|v| *v >= cursor)
        .ok_or("sync")?;
    for field in ["quotaBytes", "usedBytes"] {
        if !status[field].is_null() && json_safe_u64(&status[field]).is_none() {
            return Err("sync");
        }
        state[field] = status[field].clone();
    }

    let mut patch = Value::Null;
    let mut pulled = 0;
    let mut seen = HashSet::new();
    for item in list["items"].as_array().ok_or("sync")? {
        if !item["domain"]
            .as_str()
            .is_some_and(|d| CONFIG_SYNC_DOMAINS.contains(&d))
        {
            return Err("sync");
        }
        if item["domain"] != "settings" {
            continue;
        }
        let name = item["itemId"]
            .as_str()
            .filter(|g| GROUPS.contains(g))
            .ok_or(NEEDS_HOST)?;
        if !seen.insert(name) || item["deleted"] != false || item["schemaVersion"] != 1 {
            return Err(NEEDS_HOST);
        }
        let group = &mut state["settingsGroups"][name];
        if group.is_null() {
            return Err(NEEDS_HOST);
        }
        let version = Version {
            revision: json_safe_u64(&item["revision"]).ok_or("sync")?,
            etag: item["etag"]
                .as_str()
                .filter(|s| valid_etag(s))
                .ok_or("sync")?
                .to_owned(),
        };
        if group["etag"] == version.etag && group["revision"] == version.revision {
            continue;
        }
        if version.revision <= group["revision"].as_u64().ok_or("storage")? {
            return Err("conflict");
        }
        if !alive() {
            return Err("account");
        }
        let mut bytes = backend.get(name, generation, &version)?;
        let mut payload = key.open(&binding.id, name, &mut bytes)?;
        if payload["kind"] != "settings_group" || payload["groupId"] != name {
            return Err("sync");
        }
        let fields = payload["fields"].take();
        validate_fields(name, &fields)?;
        let old = group["fields"].as_object().ok_or("storage")?;
        if old.len() != fields.as_object().ok_or("sync")?.len() {
            return Err(NEEDS_HOST);
        }
        for (field, previous) in old {
            let record = fields.get(field).ok_or(NEEDS_HOST)?;
            clock = clock.max(json_safe_u64(&record["lamport"]).ok_or("sync")?);
            if previous["value"] == record["value"] {
                continue;
            }
            if !local
                .get(field)
                .is_some_and(|v| *v == previous["value"] || *v == record["value"])
                || matches!(
                    field.as_str(),
                    SPLIT
                        | "general.runningSend"
                        | "appearance.sidebarHidden"
                        | "notifications.sounds"
                )
                || (field == "general.defaultAgent"
                    && !record["value"].is_null()
                    && !record["value"]
                        .as_str()
                        .is_some_and(|v| HARNESS_IDS.contains(&v)))
            {
                return Err(NEEDS_HOST);
            }
            let (_, key) = field.split_once('.').ok_or(NEEDS_HOST)?;
            if local[field] != record["value"] {
                patch[name][key] = record["value"].clone();
            }
        }
        replace(group, version, fields);
        pulled += 1;
    }

    let mut uploads = Vec::new();
    let groups = state["settingsGroups"].as_object().ok_or("storage")?;
    for (name, group) in groups {
        let mut fields = group["fields"].clone();
        for (field, record) in fields.as_object_mut().ok_or("storage")? {
            let Some(value) = local.get(field) else {
                return Err(NEEDS_HOST);
            };
            let (_, key) = field.split_once('.').ok_or(NEEDS_HOST)?;
            if record["value"] == *value || patch[name].get(key).is_some() {
                continue;
            }
            if matches!(
                field.as_str(),
                SPLIT | "general.runningSend" | "appearance.sidebarHidden" | "notifications.sounds"
            ) {
                return Err(NEEDS_HOST);
            }
            clock += 1;
            if clock > store::MAX_SAFE_INTEGER {
                return Err("sync");
            }
            *record =
                json!({"value":value, "deviceId":binding.device, "updatedAt":now, "lamport":clock});
        }
        if fields != group["fields"] {
            let encrypted = key.seal(
                &binding.id,
                name,
                &json!({"kind":"settings_group","groupId":name,"fields":fields}),
            )?;
            uploads.push((name.to_owned(), fields, encrypted));
        }
    }
    // Explicitly selected local fields missing from the last snapshot need the
    // bootstrap/default and merge rules in the full service.
    for (field, value) in local.as_object().ok_or("storage")? {
        let (group, _) = field.split_once('.').ok_or("storage")?;
        if state["settingsGroups"][group]["fields"]
            .get(field)
            .is_none()
            && !value.is_null()
        {
            return Err(NEEDS_HOST);
        }
    }
    let pushed = uploads.len();
    for (name, fields, bytes) in uploads {
        if !alive() {
            return Err("account");
        }
        let group = &mut state["settingsGroups"][&name];
        let version = backend.put(
            &name,
            generation,
            &binding.device,
            group["etag"].as_str().ok_or("storage")?,
            bytes,
        )?;
        if version.revision <= group["revision"].as_u64().ok_or("storage")? {
            return Err("conflict");
        }
        replace(group, version, fields);
    }
    state["lamport"] = json!(clock);
    state["lastSyncAt"] = json!(now);
    state["cursor"] = json!(next);
    Ok(Changes {
        patch,
        state,
        pulled,
        pushed,
    })
}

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
    if records.len() >= SYNC_MAX_BACKUPS {
        return Err("storage");
    }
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
    Ok(())
}
