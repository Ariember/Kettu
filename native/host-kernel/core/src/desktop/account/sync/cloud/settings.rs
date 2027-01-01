//! Selected, consented desktop settings. Unknown fields never become local patches.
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
const GROUPS: &[&str] = &[
    "general",
    "appearance",
    "notifications",
    "thread",
    "usage",
    "terminal",
];
const LAYOUT: &[&str] = &[
    "appearance.appIcon",
    "appearance.sidebarArrangement",
    "appearance.sidebarOrder",
];
const USAGE: &[&str] = &[
    "usage.tokenUnit",
    "usage.turnDisplay",
    "usage.indicators",
    "usage.sidebar",
    "usage.limits",
];
const TERMINAL: &[&str] = &["terminal.fontSize"];
const SPLIT: &str = "general.runningSend.choice";
const ICON: &str = "appearance.appIcon.choice";
const CACHE: &str = "usage.indicators.cacheHit";

pub(super) struct Changes {
    pub(super) patch: Value,
    pub(super) state: Value,
    pub(super) pulled: usize,
    pub(super) pushed: usize,
    pub(super) review: Option<(String, Value)>,
}

fn selected(prefs: &SyncPreferences, key: &str) -> bool {
    prefs.settings
        && (FIELDS.contains(&key)
            || key == SPLIT
            || (prefs.layout && (LAYOUT.contains(&key) || key == ICON))
            || (prefs.usage && (USAGE.contains(&key) || key == CACHE))
            || (prefs.terminal && TERMINAL.contains(&key)))
}

pub(super) fn portable(source: &Value, prefs: &SyncPreferences) -> ResultOf<Value> {
    let mut out = json!({});
    for &key in FIELDS.iter().chain(LAYOUT).chain(USAGE).chain(TERMINAL) {
        if !selected(prefs, key) && !client::selected(prefs, key) {
            continue;
        }
        let (section, field) = key.split_once('.').ok_or("sync")?;
        let Some(value) = source[section].get(field) else {
            continue;
        };
        if key == "general.defaultAgent"
            && !value.is_null()
            && !value.as_str().is_some_and(|v| HARNESS_IDS.contains(&v))
        {
            return Err("sync");
        }
        if key == "general.runningSend" {
            out[SPLIT] = value.clone();
            if value == "quickReply" {
                continue;
            }
        }
        if key == "appearance.appIcon" {
            out[ICON] = value.clone();
            if value.as_str().is_some_and(|s| s.starts_with("curled-")) {
                continue;
            }
        }
        if key == "usage.indicators" {
            let indicators = value.as_array().ok_or("storage")?;
            out[CACHE] = json!(indicators.iter().any(|v| v == "cacheHit"));
            out[key] = Value::Array(
                indicators
                    .iter()
                    .filter(|v| *v != "cacheHit")
                    .cloned()
                    .collect(),
            );
            continue;
        }
        out[key] = value.clone();
    }
    Ok(out)
}

pub(super) fn patch(local: &Value, updated: &Value) -> ResultOf<Value> {
    let mut out = Value::Null;
    for (key, value) in updated.as_object().ok_or("sync")? {
        // A compatibility copy can outlive the newer choice (quickReply or
        // curled icons). It must never turn that choice back into the old one.
        if (key == "general.runningSend" && updated.get(SPLIT).is_some())
            || (key == "appearance.appIcon" && updated.get(ICON).is_some())
        {
            continue;
        }
        if local.get(key) == Some(value) {
            continue;
        }
        let path = match key.as_str() {
            SPLIT => "general.runningSend",
            ICON => "appearance.appIcon",
            CACHE => "usage.indicators",
            _ => key,
        };
        if path == "general.defaultAgent"
            && !value.is_null()
            && !value.as_str().is_some_and(|s| HARNESS_IDS.contains(&s))
        {
            return Err("sync");
        }
        let (section, name) = path.split_once('.').ok_or("sync")?;
        out[section][name] = if path == "usage.indicators" {
            let mut list = updated
                .get(path)
                .unwrap_or(&local[path])
                .as_array()
                .ok_or("sync")?
                .clone();
            if updated.get(CACHE).unwrap_or(&local[CACHE]) == true
                && !list.iter().any(|v| v == "cacheHit")
            {
                list.push(json!("cacheHit"));
            }
            Value::Array(list)
        } else {
            value.clone()
        };
    }
    if !out.is_null() {
        crate::desktop::settings::check_sync_patch(&out).map_err(|_| "sync")?;
    }
    Ok(out)
}

fn validate_fields(group: &str, fields: &Value) -> ResultOf<()> {
    for (key, record) in fields.as_object().ok_or("sync")? {
        if !key.split_once('.').is_some_and(|(s, _)| s == group)
            || !(FIELDS.contains(&key.as_str())
                || LAYOUT.contains(&key.as_str())
                || USAGE.contains(&key.as_str())
                || TERMINAL.contains(&key.as_str())
                || matches!(key.as_str(), SPLIT | ICON | CACHE))
            || record.get("value").is_none()
            || (key == CACHE && !record["value"].is_boolean())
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
            return Err("sync");
        }
    }
    Ok(())
}

pub(super) fn validate_state(state: &Value) -> ResultOf<()> {
    if state["version"] != STATE_FILE_VERSION
        || (!state["lastSyncAt"].is_null() && json_safe_u64(&state["lastSyncAt"]).is_none())
        || json_safe_u64(&state["lamport"]).is_none()
        || json_safe_u64(&state["cursor"]).is_none()
        || json_safe_u64(&state["vaultGeneration"]).is_none_or(|n| n == 0 && state["cursor"] != 0)
    {
        return Err("storage");
    }
    if !state["conflicts"].as_array().is_some_and(Vec::is_empty)
        || !state["items"]
            .as_object()
            .is_some_and(|items| items.keys().all(|k| k == client::INDEX))
        || !state["stagedExecutables"]
            .as_object()
            .is_some_and(Map::is_empty)
    {
        return Err("sync");
    }
    let groups = state["settingsGroups"].as_object().ok_or("storage")?;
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
            return Err("sync");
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
    let key = DomainKey::new(&binding.key, "settings")?;
    patch(&json!({}), local)?;
    let prefs = &binding.prefs;
    let mut state = binding.state.clone();
    let mut cursor = json_safe_u64(&state["cursor"]).ok_or("storage")?;
    let mut clock = merge::Clock {
        value: json_safe_u64(&state["lamport"]).ok_or("storage")?,
        now,
        device: &binding.device,
    };
    let status = backend.status()?;
    if status["proRequired"] == true || status["enabled"] != true {
        return Err("account");
    }
    let generation = json_safe_u64(&status["vaultGeneration"])
        .filter(|n| *n > 0)
        .ok_or("generation")?;
    if state["vaultGeneration"] != 0 && state["vaultGeneration"] != generation {
        return Err("generation");
    }
    if binding.expected_generation.is_some_and(|v| v != generation) {
        return Err("generation");
    }
    state["vaultGeneration"] = json!(generation);
    if !alive() {
        return Err("account");
    }
    // Reset the listing cursor when grants change. A previously unselected domain
    // must be read before the first conditional update of its objects.
    let scope = json!({"settings":prefs.settings,"layout":prefs.layout,"terminal":prefs.terminal,
        "usage":prefs.usage,"clientPrefs":prefs.client_prefs,"collections":prefs.collections});
    if state.get("desktopScope").is_some_and(|v| v != &scope)
        || (state.get("desktopScope").is_none()
            && (prefs.client_prefs
                || prefs.usage
                || prefs.layout
                || prefs.terminal
                || !prefs.collections.is_empty()))
    {
        cursor = 0;
    }
    state["desktopScope"] = scope;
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

    let mut pulled = 0;
    let mut seen = HashSet::new();
    let mut client_meta = None;
    for item in list["items"].as_array().ok_or("sync")? {
        let domain = item["domain"].as_str().ok_or("sync")?;
        let name = item["itemId"].as_str().ok_or("sync")?;
        validate_target(domain, name)?;
        if !seen.insert((domain, name)) {
            return Err("sync");
        }
        if domain == client::DOMAIN && prefs.client_prefs {
            if name != client::WIRE || item["deleted"] != false || item["schemaVersion"] != 1 {
                return Err("sync");
            }
            client_meta = Some(Version::from_item(item)?);
        }
        if domain != "settings" || !prefs.settings {
            continue;
        }
        if !GROUPS.contains(&name) || item["deleted"] != false || item["schemaVersion"] != 1 {
            return Err("sync");
        }
        let group = &mut state["settingsGroups"][name];
        let version = Version::from_item(item)?;
        if group["etag"] == version.etag && group["revision"] == version.revision {
            continue;
        }
        if version.revision <= group["revision"].as_u64().unwrap_or(0) {
            return Err("conflict");
        }
        if !alive() {
            return Err("account");
        }
        let mut bytes = backend.get(domain, name, generation, &version)?;
        let mut payload = key.open(&binding.id, name, &mut bytes)?;
        if payload["kind"] != "settings_group" || payload["groupId"] != name {
            return Err("sync");
        }
        let fields = payload["fields"].take();
        validate_fields(name, &fields)?;
        replace(group, version, fields);
        pulled += 1;
    }

    let mut updated = json!({});
    let mut uploads = Vec::new();
    if prefs.settings {
        for &name in GROUPS {
            let mine: Map<_, _> = local
                .as_object()
                .ok_or("storage")?
                .iter()
                .filter(|(k, _)| {
                    selected(prefs, k) && k.split_once('.').is_some_and(|(s, _)| s == name)
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if mine.is_empty() {
                continue;
            }
            let group = &state["settingsGroups"][name];
            let base = &binding.state["settingsGroups"][name]["fields"];
            let empty = json!({});
            let remote = group.get("fields").unwrap_or(&empty);
            let fields = clock.merge(&Value::Object(mine), base, remote)?;
            // A peer that predates split fields writes only the parent.
            let mut effective = fields.clone();
            for (parent, choice) in [("general.runningSend", SPLIT), ("appearance.appIcon", ICON)] {
                if let Some(parent_record) = fields.get(parent)
                    && let Some(choice_record) = fields.get(choice)
                    && parent_record["lamport"].as_u64() > choice_record["lamport"].as_u64()
                {
                    effective[choice] = parent_record.clone();
                }
            }
            for (field, record) in effective.as_object().ok_or("sync")? {
                if selected(prefs, field) {
                    updated[field] = record["value"].clone();
                }
            }
            if &fields != remote {
                let encrypted = key.seal(
                    &binding.id,
                    name,
                    &json!({"kind":"settings_group","groupId":name,"fields":fields}),
                )?;
                uploads.push((name, fields, encrypted));
            }
        }
    }
    let mut pushed = uploads.len();
    let mut patch = patch(local, &updated)?;
    if prefs.client_prefs {
        let mut values = local.clone();
        values
            .as_object_mut()
            .ok_or("storage")?
            .extend(updated.as_object().ok_or("sync")?.clone());
        if !alive() {
            return Err("account");
        }
        let result = client::exchange(
            binding,
            backend,
            client_meta,
            &values,
            &mut state,
            &mut clock,
            &alive,
        )?;
        if result.review.is_some() {
            return Ok(Changes {
                patch: Value::Null,
                state: binding.state.clone(),
                pulled: 0,
                pushed: 0,
                review: result.review,
            });
        }
        if !result.patch.is_null() {
            for (section, fields) in result.patch.as_object().ok_or("sync")? {
                for (field, value) in fields.as_object().ok_or("sync")? {
                    patch[section][field] = value.clone();
                }
            }
        }
        pulled += result.pulled;
        pushed += result.pushed;
    }
    for (name, fields, bytes) in uploads {
        if !alive() {
            return Err("account");
        }
        let group = &mut state["settingsGroups"][name];
        let version = backend.put(
            "settings",
            name,
            generation,
            &binding.device,
            group["etag"].as_str(),
            bytes,
        )?;
        if version.revision <= group["revision"].as_u64().unwrap_or(0) {
            return Err("conflict");
        }
        replace(group, version, fields);
    }
    state["lamport"] = json!(clock.value);
    state["lastSyncAt"] = json!(now);
    state["cursor"] = json!(next);
    Ok(Changes {
        patch,
        state,
        pulled,
        pushed,
        review: None,
    })
}
