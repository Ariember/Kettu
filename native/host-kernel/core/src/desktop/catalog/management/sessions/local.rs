use super::*;
use time::OffsetDateTime;

const MAX_PATH_CHARS: usize = 1024;
const MAX_OPTION_KEYS: usize = 32;
const MAX_OPTION_ID_CHARS: usize = 128;
const MAX_OPTION_VALUE_CHARS: usize = 16_384;
const MAX_PREPARED_CONFIG_ITEMS: usize = 32;
const PROVIDER_MAX_MODEL_ID_CHARS: usize = 256;
const AGENT_OPTIONS_VERSION: u64 = 1;

fn is_valid_provider_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

pub(super) fn parse_provider_param(value: &Value) -> ResultOf<Option<Value>> {
    if value.is_null() {
        return Ok(None);
    }
    let obj = value.as_object().ok_or(INVALID)?;
    for k in obj.keys() {
        if !matches!(k.as_str(), "providerId" | "model" | "protocol") {
            return Err("unexpected_field");
        }
    }
    let provider_id = obj
        .get("providerId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_valid_provider_id(s))
        .ok_or(INVALID)?;
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| {
            !s.is_empty()
                && utf16_len(s) <= PROVIDER_MAX_MODEL_ID_CHARS
                && !has_control_char(s)
                && !s.chars().any(char::is_whitespace)
        })
        .ok_or(INVALID)?;
    let mut out = json!({
        "providerId": provider_id,
        "model": model,
    });
    if let Some(proto_val) = obj.get("protocol") {
        let proto = proto_val
            .as_str()
            .filter(|p| matches!(*p, "anthropic" | "chat" | "responses" | "gemini"))
            .ok_or(INVALID)?;
        out["protocol"] = json!(proto);
    }
    Ok(Some(out))
}

pub(super) fn parse_options_map(value: &Value) -> ResultOf<Map<String, Value>> {
    let obj = value.as_object().ok_or(INVALID)?;
    if obj.len() > MAX_OPTION_KEYS {
        return Err(INVALID);
    }
    let mut out = Map::with_capacity(obj.len());
    for (k, v) in obj {
        if k.is_empty() || utf16_len(k) > MAX_OPTION_ID_CHARS || has_control_char(k) {
            return Err(INVALID);
        }
        match v {
            Value::Bool(_) => {
                out.insert(k.clone(), v.clone());
            }
            Value::String(s) if utf16_len(s) <= MAX_OPTION_VALUE_CHARS && !has_control_char(s) => {
                out.insert(k.clone(), v.clone());
            }
            _ => return Err(INVALID),
        }
    }
    Ok(out)
}

fn parse_agent_id(value: &Value) -> ResultOf<&str> {
    value
        .as_str()
        .filter(|s| valid_live_agent_id(s))
        .ok_or(INVALID)
}

fn sanitize_wire_text(value: &str, max_utf16: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        if ch.is_control() && ch != '\t' && ch != '\n' {
            continue;
        }
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

fn validate_active_parent<'a>(
    parent_handle_val: &Value,
    directory: &'a Directory<'a>,
    owners: &[ProjectRecord],
    active_sessions: &Handles,
    archived_sessions: &HashMap<String, (u64, String)>,
) -> ResultOf<(&'a SessionRecord, String)> {
    let handle = text(parent_handle_val, 64)?;
    let key = match lookup(active_sessions, parent_handle_val) {
        Ok(k) => k,
        Err("not_found") if archived_sessions.values().any(|(_, h)| h == handle) => {
            return Err(RESTRICTED);
        }
        Err(err) => return Err(err),
    };
    let &parent = directory.records.get(key).ok_or("not_found")?;
    if parent.archived_at.is_some() || is_archived_session(parent, &directory.records) {
        return Err(RESTRICTED);
    }
    if parent.origin != SessionOrigin::User
        || parent.parent_id.is_some()
        || !linkable_session(parent)
        || !is_listed_session(parent, &directory.records)
    {
        return Err(RESTRICTED);
    }
    let parent_scratch =
        directory
            .scratch
            .is_scratch_record(parent, &directory.records, HOST_IS_WINDOWS);
    if !parent_scratch
        && let Some(owner) = projects::owning_project(parent, owners)
        && owner.archived_at.is_some()
    {
        return Err(RESTRICTED);
    }
    Ok((parent, handle.to_owned()))
}

fn resolve_authorized_project<'a>(
    raw_path: &str,
    owners: &'a [ProjectRecord],
    active_projects: &Handles,
) -> ResultOf<&'a ProjectRecord> {
    let target_key = path_key(raw_path, HOST_IS_WINDOWS);
    let authorized = active_projects
        .iter()
        .find(|(p, _)| path_key(p, HOST_IS_WINDOWS) == target_key)
        .ok_or("project_unavailable")?;
    let owner = owners
        .iter()
        .find(|p| {
            path_key(&p.path, HOST_IS_WINDOWS) == path_key(&authorized.0, HOST_IS_WINDOWS)
                && p.archived_at.is_none()
        })
        .ok_or("project_unavailable")?;
    if !is_existing_dir(&owner.path) {
        return Err("project_unavailable");
    }
    Ok(owner)
}

fn load_cached_prepared_options(
    profile: &Path,
    agent_id: &str,
    overrides: Option<&Map<String, Value>>,
) -> ResultOf<Vec<Value>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(raw) = read_safe_json(
        profile,
        &["state", "agent-options.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        let obj = require_object(&raw)?;
        require_version(obj, AGENT_OPTIONS_VERSION)?;
        if let Some(entry) = obj
            .get("agents")
            .and_then(Value::as_object)
            .and_then(|m| m.get(agent_id))
            .and_then(Value::as_object)
        {
            let remembered = entry.get("remembered").and_then(Value::as_object);
            if let Some(config) = entry.get("config").and_then(Value::as_array) {
                for item in config {
                    if out.len() >= MAX_PREPARED_CONFIG_ITEMS {
                        break;
                    }
                    let Some(c) = item.as_object() else {
                        continue;
                    };
                    let Some(id) = c
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    if !seen.insert(id.to_owned()) {
                        continue;
                    }
                    let name = c.get("name").and_then(Value::as_str).unwrap_or(id);
                    let category = c.get("category").and_then(Value::as_str);
                    let choice_count = if c.get("type").and_then(Value::as_str) == Some("select") {
                        c.get("options")
                            .and_then(Value::as_array)
                            .map_or(0, Vec::len)
                    } else {
                        0
                    };
                    let value = overrides
                        .and_then(|o| o.get(id))
                        .or_else(|| remembered.and_then(|r| r.get(id)))
                        .or_else(|| c.get("value"))
                        .filter(|v| v.is_boolean() || v.is_string())
                        .cloned()
                        .unwrap_or_else(|| json!(""));
                    let mut wire = json!({
                        "id": sanitize_wire_text(id, MAX_OPTION_ID_CHARS),
                        "name": sanitize_wire_text(name, 120),
                        "value": value,
                        "choiceCount": choice_count,
                    });
                    if let Some(cat) = category {
                        wire["category"] = json!(sanitize_wire_text(cat, 40));
                    }
                    out.push(wire);
                }
            }
        }
    }
    if let Some(overrides) = overrides {
        for (k, v) in overrides {
            if out.len() >= MAX_PREPARED_CONFIG_ITEMS {
                break;
            }
            if seen.insert(k.clone()) {
                out.push(json!({
                    "id": sanitize_wire_text(k, MAX_OPTION_ID_CHARS),
                    "name": sanitize_wire_text(k, 120),
                    "value": v,
                    "choiceCount": 0,
                }));
            }
        }
    }
    Ok(out)
}

fn wire_prepared_from_held(held: &Value) -> Value {
    json!({
        "preparedHandle": held["preparedHandle"],
        "commandsHandle": held["commandsHandle"],
        "agentId": held["agentId"],
        "projectPath": held["projectPath"],
        "parentHandle": held["parentHandle"],
        "openedAt": held["openedAt"],
        "provider": held["provider"],
        "options": held["options"],
        "commandCount": 0,
        "notices": [],
    })
}

fn allocate_default_scratch_dir(profile: &Path, now: u64) -> ResultOf<String> {
    let settings = load_scratch_settings(profile)?;
    validate_profile_root(profile)?;
    let (scratch_root, make_subdir) = if let Some(custom) = settings.custom_root.as_deref() {
        if !is_absolute_path(custom, HOST_IS_WINDOWS)
            || custom.starts_with(r"\\")
            || custom.starts_with("//")
        {
            return Err(RESTRICTED);
        }
        let meta = fs::symlink_metadata(custom).map_err(|_| "project_unavailable")?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(RESTRICTED);
        }
        let real = fs::canonicalize(custom).map_err(|_| "project_unavailable")?;
        let real_str = real.to_str().ok_or(FAILED)?;
        #[cfg(windows)]
        let real_str = real_str.strip_prefix(r"\\?\").unwrap_or(real_str);
        if resolve_root_variants(&profile.join("bots"), HOST_IS_WINDOWS)
            .iter()
            .any(|root| is_in_bots_root(real_str, root, HOST_IS_WINDOWS))
        {
            return Err(RESTRICTED);
        }
        if !settings.session_subdirs {
            return Ok(real_str.to_owned());
        }
        (PathBuf::from(real_str), true)
    } else {
        let root = profile.join("scratch");
        if let Some((_, meta)) = probe_rel_entry(profile, &["scratch"])? {
            if !meta.is_dir() {
                return Err("host_start_failed");
            }
        } else {
            fs::create_dir(&root).map_err(|_| FAILED)?;
        }
        (root, true)
    };
    let _ = make_subdir;

    let nanos = i128::from(now) * 1_000_000;
    let dt = OffsetDateTime::from_unix_timestamp_nanos(nanos).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let date = dt.date();
    let day = format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    );

    for _ in 0..8 {
        let mut rand = [0u8; 3];
        getrandom::fill(&mut rand).map_err(|_| FAILED)?;
        let name = format!(
            "scratch-{day}-{:02x}{:02x}{:02x}",
            rand[0], rand[1], rand[2]
        );
        let candidate = scratch_root.join(&name);
        match fs::create_dir(&candidate) {
            Ok(()) => {
                let real = fs::canonicalize(&candidate).unwrap_or(candidate);
                let path_str = real.to_str().ok_or(FAILED)?;
                #[cfg(windows)]
                let path_str = path_str.strip_prefix(r"\\?\").unwrap_or(path_str);
                return Ok(path_str.to_owned());
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => return Err(FAILED),
        }
    }
    Err(FAILED)
}

/// Prepares local session metadata/options in `local_state` without launching any agent process.
pub(super) fn prepare_local(
    management: &Management,
    profile: &Path,
    directory: &Directory,
    owners: &[ProjectRecord],
    data: &Value,
    active_projects: &Handles,
    active_sessions: &Handles,
    local_state: Option<&mut Value>,
    now: u64,
) -> ResultOf<Value> {
    fields(
        data,
        &[
            "agentId",
            "projectPath",
            "parentHandle",
            "options",
            "provider",
            "replace",
        ],
    )?;
    let agent_id = parse_agent_id(&data["agentId"])?;
    let project_path = match data.get("projectPath") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text(v, MAX_PATH_CHARS)?),
    };
    let options = match data.get("options") {
        None => None,
        Some(v) => Some(parse_options_map(v)?),
    };
    let provider_field = match data.get("provider") {
        None => None,
        Some(v) => Some(parse_provider_param(v)?),
    };
    let replace = match data.get("replace") {
        None => false,
        Some(v) => v.as_bool().ok_or(INVALID)?,
    };

    check_host_pending_state(profile)?;

    let (parent_id, parent_handle) = match data.get("parentHandle") {
        None => (None, None),
        Some(v) => {
            let (parent, handle) = validate_active_parent(
                v,
                directory,
                owners,
                active_sessions,
                &management.archived_sessions,
            )?;
            if let Some(pp) = project_path
                && path_key(&parent.project_path, HOST_IS_WINDOWS) != path_key(pp, HOST_IS_WINDOWS)
            {
                return Err(INVALID);
            }
            (Some(parent.id.clone()), Some(handle))
        }
    };

    let validated_project: Option<String> = match project_path {
        None => None,
        Some(pp) => {
            let owner = resolve_authorized_project(pp, owners, active_projects)?;
            Some(owner.path.clone())
        }
    };

    let Some(state) = local_state else {
        // Without caller-owned state storage, do not mint an untracked prepared handle.
        return Err(FAILED);
    };
    if !state.is_object() {
        *state = json!({});
    }

    // Reuse an existing matching prepared session when options/provider/replace are not set.
    if !replace
        && options.is_none()
        && provider_field.is_none()
        && let Some(prev) = state.get("prepared").filter(|v| v.is_object())
        && prev["agentId"].as_str() == Some(agent_id)
        && prev["projectPath"].as_str() == validated_project.as_deref()
        && prev["parentId"].as_str() == parent_id.as_deref()
    {
        return Ok(json!({
            "action": "prepare",
            "prepared": wire_prepared_from_held(prev),
            "reused": true,
        }));
    }

    let wire_options = load_cached_prepared_options(profile, agent_id, options.as_ref())?;
    let prepared_handle = random_uuid_v4()?;
    let commands_handle = random_uuid_v4()?;
    let session_id = random_uuid_v4()?;
    let explicit_official = matches!(provider_field, Some(None));
    let provider_value = provider_field.flatten().unwrap_or(Value::Null);
    let option_overrides = options
        .map(Value::Object)
        .unwrap_or_else(|| Value::Object(Map::new()));

    let held = json!({
        "preparedHandle": prepared_handle,
        "commandsHandle": commands_handle,
        "sessionId": session_id,
        "agentId": agent_id,
        "projectPath": validated_project,
        "parentId": parent_id,
        "parentHandle": parent_handle,
        "openedAt": now,
        "provider": provider_value,
        "explicitOfficial": explicit_official,
        "options": wire_options,
        "optionOverrides": option_overrides,
    });
    let wire = wire_prepared_from_held(&held);
    state["prepared"] = held;

    Ok(json!({
        "action": "prepare",
        "prepared": wire,
        "reused": false,
    }))
}

pub(super) fn set_prepared_option(
    data: &Value,
    local_state: Option<&mut Value>,
) -> ResultOf<Value> {
    fields(data, &["preparedHandle", "optionId", "value"])?;
    let prepared_handle = text(&data["preparedHandle"], 64)?;
    let option_id = text(&data["optionId"], MAX_OPTION_ID_CHARS)?;
    let value = data.get("value").ok_or(INVALID)?;
    match value {
        Value::Bool(_) => {}
        Value::String(s) if utf16_len(s) <= MAX_OPTION_VALUE_CHARS && !has_control_char(s) => {}
        _ => return Err(INVALID),
    }

    let Some(state) = local_state else {
        return Err("not_found");
    };
    let Some(held) = state.get_mut("prepared").filter(|v| v.is_object()) else {
        return Err("not_found");
    };
    if held["preparedHandle"].as_str() != Some(prepared_handle) {
        return Err("not_found");
    }

    if let Some(opts) = held.get_mut("options").and_then(Value::as_array_mut) {
        if let Some(existing) = opts
            .iter_mut()
            .find(|item| item["id"].as_str() == Some(option_id))
        {
            existing["value"] = value.clone();
        } else if opts.len() < MAX_PREPARED_CONFIG_ITEMS {
            opts.push(json!({
                "id": sanitize_wire_text(option_id, MAX_OPTION_ID_CHARS),
                "name": sanitize_wire_text(option_id, 120),
                "value": value,
                "choiceCount": 0,
            }));
        }
    }
    if let Some(overrides) = held
        .get_mut("optionOverrides")
        .and_then(Value::as_object_mut)
    {
        overrides.insert(option_id.to_owned(), value.clone());
    }

    Ok(json!({
        "action": "setPreparedOption",
        "preparedHandle": prepared_handle,
        "optionId": option_id,
        "value": value,
    }))
}

pub(super) fn discard_prepared(data: &Value, local_state: Option<&mut Value>) -> ResultOf<Value> {
    fields(data, &["preparedHandle"])?;
    let expected = match data.get("preparedHandle") {
        None => None,
        Some(v) => Some(text(v, 64)?),
    };
    let Some(state) = local_state else {
        return Ok(json!({"action": "discard", "discarded": false}));
    };
    let matches = state
        .get("prepared")
        .filter(|v| v.is_object())
        .is_some_and(|held| expected.is_none_or(|h| held["preparedHandle"].as_str() == Some(h)));
    if matches {
        if let Some(obj) = state.as_object_mut() {
            obj.remove("prepared");
        }
        Ok(json!({"action": "discard", "discarded": true}))
    } else {
        Ok(json!({"action": "discard", "discarded": false}))
    }
}

/// Claims and consumes a held prepared session from `local_state` matching `target`, mirroring
/// `SessionLifecycle.claimPreparedForCreate` in `live-session-controls-lifecycle.ts`.
pub(super) fn claim_prepared(local_state: &mut Value, target: &Value) -> ResultOf<Option<Value>> {
    let obj = target.as_object().ok_or(INVALID)?;
    if obj.get("worktree").is_some_and(|v| !v.is_null())
        || obj.get("role").is_some_and(|v| !v.is_null())
        || obj.contains_key("provider")
    {
        return Ok(None);
    }
    let agent_id = parse_agent_id(obj.get("agentId").unwrap_or(&Value::Null))?;
    let project_path = match obj.get("projectPath") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text(v, MAX_PATH_CHARS)?),
    };
    let parent_id = match obj.get("parentId") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text(v, 256)?),
    };
    let explicit_handle = match obj.get("preparedHandle") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text(v, 64)?),
    };

    let matched = local_state
        .get("prepared")
        .filter(|v| v.is_object())
        .is_some_and(|held| {
            let handle_ok =
                explicit_handle.is_none_or(|h| held["preparedHandle"].as_str() == Some(h));
            let project_ok = match (held["projectPath"].as_str(), project_path) {
                (None, None) => true,
                (None, Some(_)) | (Some(_), None) if parent_id.is_some() => true,
                (Some(a), Some(b)) => path_key(a, HOST_IS_WINDOWS) == path_key(b, HOST_IS_WINDOWS),
                _ => false,
            };
            handle_ok
                && held["agentId"].as_str() == Some(agent_id)
                && project_ok
                && held["parentId"].as_str() == parent_id
        });
    if !matched {
        return Ok(None);
    }
    Ok(local_state
        .as_object_mut()
        .and_then(|m| m.remove("prepared")))
}

/// Creates a local session record in `sessions.json` (and initializes its header in `threads.db`
/// when present) without starting Node or executing an agent process.
pub(super) fn create_local(
    management: &Management,
    profile: &Path,
    directory: &Directory,
    owners: &[ProjectRecord],
    store: &mut Index<'_>,
    data: &Value,
    active_projects: &Handles,
    active_sessions: &Handles,
    mut local_state: Option<&mut Value>,
    checkout: Option<&Value>,
    job: Option<turn::JobOrigin<'_>>,
    now: u64,
) -> ResultOf<Value> {
    fields(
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
    )?;
    let agent_id = parse_agent_id(&data["agentId"])?;
    let raw_project_path = match data.get("projectPath") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text(v, MAX_PATH_CHARS)?),
    };
    let given_title = match data.get("title") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let cleaned = text(v, 200)?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if cleaned.is_empty() {
                return Err(INVALID);
            }
            Some(cleaned)
        }
    };
    let explicit_options = match data.get("options") {
        None => None,
        Some(v) => Some(parse_options_map(v)?),
    };
    let explicit_provider = match data.get("provider") {
        None => None,
        Some(v) => Some(parse_provider_param(v)?),
    };
    let explicit_prepared_handle = match data.get("preparedHandle") {
        None | Some(Value::Null) => None,
        Some(v) => Some(text(v, 64)?),
    };

    check_host_pending_state(profile)?;

    let parent_opt = if let Some(turn::JobOrigin::Routine(reference)) = job
        && let Some(parent) = reference["parentSessionId"].as_str()
    {
        let row = store.value["sessions"]
            .as_array()
            .and_then(|rows| rows.iter().find(|r| r["id"] == parent))
            .ok_or(RESTRICTED)?;
        let &record = directory.records.get(parent).ok_or(RESTRICTED)?;
        if record.origin != SessionOrigin::Routine
            || record.parent_id.is_some()
            || record.archived_at.is_some()
            || row["routine"]["runId"] != reference["runId"]
            || row["routine"]["routineId"] != reference["routineId"]
            || row["routine"]["allowSubsessions"] != true
            || reference["allowSubsessions"] != false
            || row["agentId"] != agent_id
            || Some(record.project_path.as_str()) != raw_project_path
            || crate::desktop::schedules::active_run_for_session(profile, parent)?
                .is_none_or(|run| reference["runId"] != run.id || run.status != "running")
        {
            return Err(RESTRICTED);
        }
        Some(record)
    } else {
        match data.get("parentHandle") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let (parent, _) = validate_active_parent(
                    v,
                    directory,
                    owners,
                    active_sessions,
                    &management.archived_sessions,
                )?;
                if let Some(pp) = raw_project_path
                    && path_key(&parent.project_path, HOST_IS_WINDOWS)
                        != path_key(pp, HOST_IS_WINDOWS)
                {
                    return Err(INVALID);
                }
                Some(parent)
            }
        }
    };

    // Validate index array shape and open threads.db RW BEFORE any filesystem or state mutation.
    if !store.value["sessions"].is_array() {
        return Err(FAILED);
    }
    let mut threads_conn = db::open_threads_write(profile)?;

    let (project_path, is_scratch, project_owner, folders, created_scratch_dir) =
        if let Some(parent) = parent_opt {
            let parent_scratch =
                directory
                    .scratch
                    .is_scratch_record(parent, &directory.records, HOST_IS_WINDOWS);
            let owner_path = if parent_scratch {
                None
            } else {
                parent.project_owner.clone().or_else(|| {
                    projects::owning_project(parent, owners).and_then(|o| {
                        (path_key(&o.path, HOST_IS_WINDOWS)
                            != path_key(&parent.project_path, HOST_IS_WINDOWS))
                        .then(|| o.path.clone())
                    })
                })
            };
            let parent_folders = store.value["sessions"]
                .as_array()
                .and_then(|arr| arr.iter().find(|r| r["id"] == parent.id))
                .and_then(|r| r.get("folders"))
                .and_then(Value::as_array)
                .cloned();
            (
                parent.project_path.clone(),
                parent_scratch,
                owner_path,
                parent_folders,
                None,
            )
        } else if let Some(turn::JobOrigin::Bot(reference)) = job
            && let Some(pp) = raw_project_path
            && profile
                .join("bots")
                .join(reference["botId"].as_str().ok_or(INVALID)?)
                .join("workspace")
                == Path::new(pp)
        {
            (pp.to_owned(), false, None, None, None)
        } else if let Some(pp) = raw_project_path {
            let owner = resolve_authorized_project(pp, owners, active_projects)?;
            let multi_folders = if !owner.folders.is_empty() {
                let mut all = Vec::with_capacity(1 + owner.folders.len());
                all.push(json!(owner.path));
                for f in &owner.folders {
                    all.push(json!(f));
                }
                Some(all)
            } else {
                None
            };
            (owner.path.clone(), false, None, multi_folders, None)
        } else {
            let allocated = allocate_default_scratch_dir(profile, now)?;
            (allocated.clone(), true, None, None, Some(allocated))
        };

    // Adopt matching local prepared session if present in `local_state`.
    let adopted = if let Some(state) = local_state.as_deref_mut() {
        let mut target = json!({
            "agentId": agent_id,
            "projectPath": if is_scratch { Value::Null } else { json!(project_path) },
            "parentId": parent_opt.map(|p| p.id.as_str()),
        });
        if let Some(h) = explicit_prepared_handle {
            target["preparedHandle"] = json!(h);
        } else if explicit_provider.is_some() {
            target["provider"] = Value::Null;
        }
        match claim_prepared(state, &target) {
            Ok(val) => val,
            Err(err) => {
                if let Some(dir) = created_scratch_dir {
                    let _ = fs::remove_dir(dir);
                }
                return Err(err);
            }
        }
    } else {
        None
    };

    let rollback_prepared = |state: &mut Option<&mut Value>, held: &Option<Value>| {
        if let (Some(st), Some(prev)) = (state.as_deref_mut(), held.as_ref())
            && st.is_object()
            && st.get("prepared").is_none()
        {
            st["prepared"] = prev.clone();
        }
    };

    let session_id = adopted
        .as_ref()
        .and_then(|h| h["sessionId"].as_str())
        .filter(|id| !directory.records.contains_key(*id))
        .map(str::to_owned)
        .unwrap_or_else(|| random_uuid_v4().unwrap_or_default());
    if session_id.is_empty() {
        rollback_prepared(&mut local_state, &adopted);
        if let Some(dir) = created_scratch_dir {
            let _ = fs::remove_dir(dir);
        }
        return Err(FAILED);
    }

    let handle = match mint_exclusive_handle(active_sessions, &management.archived_sessions) {
        Ok(h) => h,
        Err(err) => {
            rollback_prepared(&mut local_state, &adopted);
            if let Some(dir) = created_scratch_dir {
                let _ = fs::remove_dir(dir);
            }
            return Err(err);
        }
    };

    let mut merged_config = Map::new();
    if let Some(held_opts) = adopted
        .as_ref()
        .and_then(|h| h.get("optionOverrides"))
        .and_then(Value::as_object)
    {
        for (k, v) in held_opts {
            merged_config.insert(k.clone(), v.clone());
        }
    }
    if let Some(explicit) = explicit_options {
        for (k, v) in explicit {
            merged_config.insert(k, v);
        }
    }

    let (provider_val, explicit_official) = match explicit_provider {
        Some(Some(p)) => (Some(p), false),
        Some(None) => (None, true),
        None => {
            let held_prov = adopted
                .as_ref()
                .and_then(|h| h.get("provider"))
                .filter(|v| v.is_object())
                .cloned();
            let held_official = adopted
                .as_ref()
                .and_then(|h| h.get("explicitOfficial"))
                .and_then(Value::as_bool)
                == Some(true);
            (held_prov, held_official)
        }
    };

    let mut row = json!({
        "id": session_id,
        "agentId": agent_id,
        "acpSessionId": "",
        "projectPath": project_path,
        "title": given_title,
        "createdAt": now,
        "updatedAt": now,
        "lastViewedAt": now,
        "parentId": parent_opt.map(|p| p.id.as_str()),
        "origin": "user",
        "description": Value::Null,
        "branch": Value::Null,
    });
    if let Some(job) = job {
        let (origin, key, reference) = job.fields();
        row["origin"] = json!(origin);
        row[key] = reference.clone();
    }
    if is_scratch {
        row["scratch"] = json!(true);
    }
    if let Some(worktree) = checkout {
        row["worktree"] = worktree.clone();
        row["branch"] = worktree["branch"].clone();
        if worktree["externalWorktree"] == true {
            row["externalWorktree"] = json!(true);
        }
    }
    if let Some(owner) = project_owner {
        row["projectOwner"] = json!(owner);
    }
    if let Some(f) = folders
        && f.len() > 1
    {
        row["folders"] = Value::Array(f);
    }
    if given_title.is_some() {
        row["titleSource"] = json!("given");
    }
    if !merged_config.is_empty() {
        row["config"] = Value::Object(merged_config);
    }
    if let Some(p) = provider_val {
        row["provider"] = p;
    } else if explicit_official {
        row["explicitOfficial"] = json!(true);
    }

    let parsed = match parse_single_session_strict(&row) {
        Ok(rec) => rec,
        Err(err) => {
            rollback_prepared(&mut local_state, &adopted);
            if let Some(dir) = created_scratch_dir {
                let _ = fs::remove_dir(dir);
            }
            return Err(err);
        }
    };
    let projection = if job.is_some() {
        Ok(json!({"id": session_id}))
    } else {
        directory.project(&parsed, &handle)
    };
    let projected = match projection {
        Ok(summary) => summary,
        Err(err) => {
            rollback_prepared(&mut local_state, &adopted);
            if let Some(dir) = created_scratch_dir {
                let _ = fs::remove_dir(dir);
            }
            return Err(err);
        }
    };

    let mut insert = || -> ResultOf<()> {
        if threads_conn.is_none() {
            crate::desktop::threads::create_if_missing(profile)?;
            threads_conn = db::open_threads_write(profile).map_err(|_| FAILED)?;
        }
        db::insert_empty_thread_header(
            threads_conn.as_mut().ok_or(FAILED)?,
            &session_id,
            agent_id,
            given_title.as_deref(),
            now,
        )
    };
    if let Err(err) = insert() {
        rollback_prepared(&mut local_state, &adopted);
        if let Some(dir) = created_scratch_dir {
            let _ = fs::remove_dir(dir);
        }
        return Err(err);
    }

    store.value["sessions"]
        .as_array_mut()
        .ok_or(FAILED)?
        .push(row);
    if let Err(err) = store.save() {
        rollback_prepared(&mut local_state, &adopted);
        if let Some(ref mut conn) = threads_conn {
            let _ = db::remove_threads(profile, conn, std::slice::from_ref(&session_id));
        }
        if let Some(dir) = created_scratch_dir {
            let _ = fs::remove_dir(dir);
        }
        return Err(err);
    }

    Ok(json!({
        "action": "createLocal",
        "session": projected,
        "adoptedPrepared": adopted.is_some(),
    }))
}

/// Links an active user session under a top-level user parent session (or unlinks when
/// `parentHandle` is `null`), preserving single-level tree depth, project/scratch boundaries,
/// and non-pinned child invariants.
pub(super) fn link_child(
    management: &Management,
    profile: &Path,
    directory: &Directory,
    owners: &[ProjectRecord],
    store: &mut Index<'_>,
    data: &Value,
    active_sessions: &Handles,
) -> ResultOf<Value> {
    fields(data, &["handle", "parentHandle"])?;
    let handle = text(&data["handle"], 64)?;
    if !data
        .as_object()
        .is_some_and(|obj| obj.contains_key("parentHandle"))
    {
        return Err(INVALID);
    }
    check_host_pending_state(profile)?;

    let key = match lookup(active_sessions, &data["handle"]) {
        Ok(k) => k.to_owned(),
        Err("not_found")
            if management
                .archived_sessions
                .values()
                .any(|(_, h)| h == handle) =>
        {
            return Err("conflict");
        }
        Err(err) => return Err(err),
    };
    let &child = directory.records.get(key.as_str()).ok_or("not_found")?;
    if child.archived_at.is_some() {
        return Err("conflict");
    }
    if child.origin != SessionOrigin::User
        || !linkable_session(child)
        || !is_listed_session(child, &directory.records)
    {
        return Err(RESTRICTED);
    }
    let child_scratch =
        directory
            .scratch
            .is_scratch_record(child, &directory.records, HOST_IS_WINDOWS);

    let next_parent_id: Option<String> = if data["parentHandle"].is_null() {
        None
    } else {
        let (parent, _) = validate_active_parent(
            &data["parentHandle"],
            directory,
            owners,
            active_sessions,
            &management.archived_sessions,
        )?;
        if parent.id == child.id {
            return Err(INVALID);
        }
        // Keep single-level nesting: a session that already owns active user sub-sessions cannot
        // itself become a child of another session.
        if directory.records.values().any(|other| {
            other.id != child.id
                && other.parent_id.as_deref() == Some(child.id.as_str())
                && other.origin == SessionOrigin::User
                && other.archived_at.is_none()
        }) {
            return Err(RESTRICTED);
        }
        let parent_scratch =
            directory
                .scratch
                .is_scratch_record(parent, &directory.records, HOST_IS_WINDOWS);
        if parent_scratch != child_scratch
            || path_key(&parent.project_path, HOST_IS_WINDOWS)
                != path_key(&child.project_path, HOST_IS_WINDOWS)
            || !directory.can_link_parent(child, child_scratch, &parent.id)
        {
            return Err(RESTRICTED);
        }
        Some(parent.id.clone())
    };

    let row = store.value["sessions"]
        .as_array_mut()
        .ok_or(FAILED)?
        .iter_mut()
        .find(|r| r["id"] == key)
        .ok_or("not_found")?;
    let previous_parent_id = child.parent_id.clone();
    row["parentId"] = match &next_parent_id {
        Some(pid) => json!(pid),
        None => Value::Null,
    };
    if next_parent_id.is_some() {
        // Only top-level sessions may be pinned.
        forget(row, "pinnedAt");
        forget(row, "pinScope");
    }

    let updated = parse_single_session_strict(row)?;
    let projected = directory.project(&updated, handle)?;
    store.save()?;

    Ok(json!({
        "action": "linkChild",
        "session": projected,
        "parentId": next_parent_id,
        "previousParentId": previous_parent_id,
    }))
}
