use super::skills::{
    ProjectItemState, load_settings_doc, parse_mcp_projects, project_item_state, projects_switched,
    sanitize_browse_label, save_settings_doc, scope_sort_rank, write_projects_field,
};
use super::*;
use sha2::{Digest, Sha256};

const PROJECT_MCP_VERSION: u64 = 3;
const PROJECT_HOOKS_VERSION: u64 = 2;
const MAX_DECLARED_MCP: usize = 64;
const MAX_DECLARED_FILES: usize = 8;
const MAX_MCP_SERVER_ID_CHARS: usize = 200;
const MAX_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const TARGET_CHARS: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfigFormat {
    Standard,
    Opencode,
    Vscode,
    Zed,
    Toml,
}

const OTHER_PROJECT_FILES: &[(&str, ConfigFormat)] = &[
    (".codex/config.toml", ConfigFormat::Toml),
    (".grok/config.toml", ConfigFormat::Toml),
    ("opencode.json", ConfigFormat::Opencode),
    ("opencode.jsonc", ConfigFormat::Opencode),
    ("kilo.json", ConfigFormat::Opencode),
    ("kilo.jsonc", ConfigFormat::Opencode),
    ("deveco.json", ConfigFormat::Opencode),
    ("deveco.jsonc", ConfigFormat::Opencode),
    (".deveco/deveco.json", ConfigFormat::Opencode),
    (".deveco/deveco.jsonc", ConfigFormat::Opencode),
    (".gemini/settings.json", ConfigFormat::Standard),
    (".agents/mcp_config.json", ConfigFormat::Standard),
    (".pi/mcp.json", ConfigFormat::Standard),
    (".qwen/settings.json", ConfigFormat::Standard),
    (".cursor/mcp.json", ConfigFormat::Standard),
    (".vscode/mcp.json", ConfigFormat::Vscode),
    (".factory/mcp.json", ConfigFormat::Standard),
    (".qoder/settings.json", ConfigFormat::Standard),
    (".kiro/settings/mcp.json", ConfigFormat::Standard),
    (".trae/traecli.toml", ConfigFormat::Toml),
    (".gitlab/duo/mcp.json", ConfigFormat::Standard),
    ("mcp.json", ConfigFormat::Standard),
    (".zed/settings.json", ConfigFormat::Zed),
];

pub(super) fn execute(
    profile: &Path,
    data: &Value,
    records: &[ProjectRecord],
    handles: &Handles,
) -> ResultOf<Value> {
    let action = data["action"].as_str().ok_or(INVALID)?;
    match action {
        "mcp" => {
            fields(data, &["handle"])?;
            let index = authorize_project(handles, records, &data["handle"])?;
            let project_path = &records[index].path;
            let doc = load_settings_doc(profile)?;
            let overview = inspect_project_mcp(profile, project_path)?;
            let managed = build_managed_mcp(&doc.value, project_path)?;
            Ok(json!({
                "action": "mcp",
                "path": project_path,
                "overview": overview,
                "managed": managed,
                "managedSupported": true,
            }))
        }
        "toggleMcp" => {
            fields(data, &["handle", "serverId", "enabled"])?;
            let index = authorize_project(handles, records, &data["handle"])?;
            let project_path = &records[index].path;
            let raw_id = data["serverId"].as_str().ok_or(INVALID)?;
            let server_id = raw_id.trim();
            if server_id.is_empty()
                || utf16_len(raw_id) > MAX_MCP_SERVER_ID_CHARS
                || has_control_char(raw_id)
            {
                return Err(INVALID);
            }
            let enabled = data["enabled"].as_bool().ok_or(INVALID)?;

            let doc = load_settings_doc(profile)?;
            if doc.hosting_enabled {
                return Err(RESTRICTED);
            }

            // Validate and inspect overview BEFORE mutating settings.json.
            let overview = inspect_project_mcp(profile, project_path)?;

            let mut next = doc.value.clone();
            let next_obj = next.as_object_mut().ok_or(FAILED)?;
            next_obj.insert("version".to_owned(), Value::from(1));
            let servers_arr = match next_obj
                .get_mut("marketplace")
                .and_then(Value::as_object_mut)
                .and_then(|mp| mp.get_mut("mcp"))
            {
                Some(Value::Array(arr)) => arr,
                Some(_) => return Err(FAILED),
                None => return Err("not_found"),
            };

            let mut target_idx = None;
            for (idx, item) in servers_arr.iter().enumerate() {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                if obj.get("id").and_then(Value::as_str) != Some(server_id) {
                    continue;
                }
                if is_plugin_server(obj, server_id) {
                    return Err("not_found");
                }
                target_idx = Some(idx);
                break;
            }
            let idx = target_idx.ok_or("not_found")?;
            let existing = servers_arr[idx].as_object().ok_or(FAILED)?;
            let on = existing.get("on").and_then(Value::as_bool).unwrap_or(false);
            if !on {
                return Err(RESTRICTED);
            }
            let current_projects = parse_mcp_projects(existing.get("projects"), true)?;
            let next_projects =
                projects_switched(current_projects.as_ref(), project_path, enabled)?;
            let mutated = next_projects != current_projects;
            if mutated {
                let row = servers_arr[idx].as_object_mut().ok_or(FAILED)?;
                write_projects_field(row, next_projects.as_ref());
            }
            // Validate and project all managed servers BEFORE writing settings.json
            // so malformed sibling entries fail before any side effect.
            let managed = build_managed_mcp(&next, project_path)?;
            if mutated {
                save_settings_doc(profile, &doc, &next)?;
            }
            Ok(json!({
                "action": "toggleMcp",
                "path": project_path,
                "overview": overview,
                "managed": managed,
                "managedSupported": true,
            }))
        }
        "allowMcpConfig" => {
            fields(data, &["handle"])?;
            let index = authorize_project(handles, records, &data["handle"])?;
            let project_path = &records[index].path;
            let doc = load_settings_doc(profile)?;
            if doc.hosting_enabled {
                return Err(RESTRICTED);
            }

            // Validate managed servers, folder key, pending questions, project configs,
            // and both consent stores BEFORE any write.
            let managed = build_managed_mcp(&doc.value, project_path)?;
            let folder_key = resolve_folder_key(profile, project_path)?;
            check_no_pending_folder_questions(profile, &records[index])?;
            let servers = folder_servers(project_path)?;
            let mut mcp_store =
                ConsentFile::load(profile, "project-mcp.json", PROJECT_MCP_VERSION)?;
            let mut hooks_store =
                ConsentFile::load(profile, "project-hooks.json", PROJECT_HOOKS_VERSION)?;

            let mcp_changed = allow_skipped_mcp(&mut mcp_store.value, &folder_key)?;
            let hooks_changed = allow_skipped_hooks(&mut hooks_store.value, &folder_key)?;
            commit_allowed_consents(
                profile,
                &mcp_store,
                mcp_changed,
                &hooks_store,
                hooks_changed,
            )?;

            let overview = build_mcp_overview(
                project_path,
                &folder_key,
                &servers,
                &mcp_store.value,
                &hooks_store.value,
            );
            Ok(json!({
                "action": "allowMcpConfig",
                "path": project_path,
                "overview": overview,
                "managed": managed,
                "managedSupported": true,
            }))
        }
        _ => Err(INVALID),
    }
}

// ---------------------------------------------------------------------------
// Managed MCP servers projection
// ---------------------------------------------------------------------------

fn is_plugin_server(obj: &Map<String, Value>, id: &str) -> bool {
    obj.get("source").and_then(Value::as_str) == Some("plugin") || id.starts_with("plugin:")
}

fn spec_runs(spec: Option<&Value>) -> String {
    let Some(obj) = spec.and_then(Value::as_object) else {
        return String::new();
    };
    match obj.get("type").and_then(Value::as_str) {
        Some("http") => obj
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        Some("stdio") => {
            let cmd = obj.get("command").and_then(Value::as_str).unwrap_or("");
            let mut parts = vec![cmd];
            if let Some(args) = obj.get("args").and_then(Value::as_array) {
                for arg in args {
                    if let Some(s) = arg.as_str() {
                        parts.push(s);
                    }
                }
            }
            parts.join(" ")
        }
        _ => String::new(),
    }
}

fn build_managed_mcp(settings: &Value, project_path: &str) -> ResultOf<Vec<Value>> {
    let Some(mcp_val) = settings
        .get("marketplace")
        .and_then(Value::as_object)
        .and_then(|mp| mp.get("mcp"))
    else {
        return Ok(Vec::new());
    };
    let arr = mcp_val.as_array().ok_or(FAILED)?;

    struct Projected {
        id: String,
        name: String,
        title: String,
        sort_title: String,
        endpoint: String,
        state: ProjectItemState,
    }

    let mut rows = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if is_plugin_server(obj, id) {
            continue;
        }
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(on) = obj.get("on").and_then(Value::as_bool) else {
            continue;
        };
        let raw_title = obj.get("title").and_then(Value::as_str).unwrap_or("");
        let sort_base = if !raw_title.is_empty() {
            raw_title
        } else {
            name
        };
        let projects = parse_mcp_projects(obj.get("projects"), true)?;
        let state = project_item_state(on, projects.as_ref(), project_path);
        let raw_endpoint = spec_runs(obj.get("spec"));
        rows.push(Projected {
            id: id.to_owned(),
            name: sanitize_browse_label(name, id),
            title: if raw_title.is_empty() {
                String::new()
            } else {
                sanitize_browse_label(raw_title, "")
            },
            sort_title: sort_base.to_lowercase(),
            endpoint: if raw_endpoint.is_empty() {
                String::new()
            } else {
                sanitize_browse_label(&raw_endpoint, "")
            },
            state,
        });
    }

    rows.sort_by(|a, b| {
        scope_sort_rank(a.state.scope)
            .cmp(&scope_sort_rank(b.state.scope))
            .then_with(|| a.sort_title.cmp(&b.sort_title))
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(rows
        .into_iter()
        .take(MAX_DECLARED_MCP)
        .map(|row| {
            let mut out = Map::new();
            out.insert("id".to_owned(), Value::String(row.id));
            out.insert("name".to_owned(), Value::String(row.name));
            if !row.title.is_empty() {
                out.insert("title".to_owned(), Value::String(row.title));
            }
            if !row.endpoint.is_empty() {
                out.insert("endpoint".to_owned(), Value::String(row.endpoint));
            }
            out.insert("active".to_owned(), Value::Bool(row.state.active));
            out.insert(
                "scope".to_owned(),
                Value::String(row.state.scope.to_owned()),
            );
            out.insert("canToggle".to_owned(), Value::Bool(row.state.can_toggle));
            out.insert("pluginDisabled".to_owned(), Value::Bool(false));
            Value::Object(out)
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Project MCP overview & consent store (`project-mcp.json`, `project-hooks.json`)
// ---------------------------------------------------------------------------

struct ConsentFile<'a> {
    profile: &'a Path,
    name: &'static str,
    original: Option<Vec<u8>>,
    value: Value,
}

struct PendingConsentWrite {
    name: &'static str,
    bytes: Vec<u8>,
}

fn read_state_file_bytes(profile: &Path, name: &str) -> ResultOf<Option<Vec<u8>>> {
    validate_profile_root(profile)?;
    let Some((path, meta)) = probe_rel_entry(profile, &["state", name])? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("host_start_failed");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return Err(RESTRICTED);
        }
    }
    if meta.len() > MAX_AUX_JSON_BYTES as u64 {
        return Err(FAILED);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_AUX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FAILED)?;
    if bytes.len() > MAX_AUX_JSON_BYTES {
        return Err(FAILED);
    }
    Ok(Some(bytes))
}

impl<'a> ConsentFile<'a> {
    fn load(profile: &'a Path, name: &'static str, version: u64) -> ResultOf<Self> {
        let original = read_state_file_bytes(profile, name)?;
        let value = match &original {
            Some(bytes) => {
                let parsed: Value = serde_json::from_slice(bytes).map_err(|_| FAILED)?;
                match name {
                    "project-mcp.json" => migrate_project_mcp(&parsed)?,
                    "project-hooks.json" => migrate_project_hooks(&parsed)?,
                    _ => {
                        let obj = require_object(&parsed)?;
                        require_version(obj, version)?;
                        if !obj.get("folders").is_some_and(Value::is_object) {
                            return Err(FAILED);
                        }
                        parsed
                    }
                }
            }
            None => json!({ "version": version, "folders": {} }),
        };
        Ok(Self {
            profile,
            name,
            original,
            value,
        })
    }

    fn verify_unchanged(&self) -> ResultOf<()> {
        let current = read_state_file_bytes(self.profile, self.name)?;
        if current != self.original {
            return Err("conflict");
        }
        Ok(())
    }

    fn prepare_commit(&self) -> ResultOf<PendingConsentWrite> {
        self.verify_unchanged()?;
        let bytes = serde_json::to_vec(&self.value).map_err(|_| FAILED)?;
        if bytes.len() > MAX_AUX_JSON_BYTES {
            return Err(FAILED);
        }
        Ok(PendingConsentWrite {
            name: self.name,
            bytes,
        })
    }
}

fn commit_allowed_consents(
    profile: &Path,
    mcp_store: &ConsentFile<'_>,
    mcp_changed: bool,
    hooks_store: &ConsentFile<'_>,
    hooks_changed: bool,
) -> ResultOf<()> {
    if !mcp_changed && !hooks_changed {
        return Ok(());
    }
    let mut to_commit = Vec::new();
    if mcp_changed {
        to_commit.push(mcp_store.prepare_commit()?);
    } else {
        mcp_store.verify_unchanged()?;
    }
    if hooks_changed {
        to_commit.push(hooks_store.prepare_commit()?);
    } else {
        hooks_store.verify_unchanged()?;
    }
    commit_consent_files(profile, to_commit)
}

fn commit_consent_files(profile: &Path, writes: Vec<PendingConsentWrite>) -> ResultOf<()> {
    let state_dir = profile.join("state");
    match probe_rel_entry(profile, &["state"])? {
        Some((_, meta)) if !meta.is_dir() => return Err("host_start_failed"),
        Some(_) => {}
        None => fs::create_dir(&state_dir).map_err(|_| FAILED)?,
    }
    let mut staged = Vec::with_capacity(writes.len());
    for item in writes {
        let mut tmp = tempfile::NamedTempFile::new_in(&state_dir).map_err(|_| FAILED)?;
        tmp.write_all(&item.bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| FAILED)?;
        staged.push((tmp, state_dir.join(item.name)));
    }
    // Commit point: persist staged consent files atomically.
    for (tmp, dest) in staged {
        tmp.persist(&dest).map_err(|_| FAILED)?;
    }
    Ok(())
}

fn check_no_pending_folder_questions(profile: &Path, record: &ProjectRecord) -> ResultOf<()> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "folder-questions.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    let obj = require_object(&raw)?;
    require_version(obj, FOLDER_QUESTIONS_VERSION)?;
    let sessions_map = obj
        .get("sessions")
        .and_then(Value::as_object)
        .ok_or(FAILED)?;
    if sessions_map.is_empty() {
        return Ok(());
    }
    let sessions_store = Index::sessions(profile)?;
    let sessions = parse_sessions_file(&sessions_store.value)?;
    let mut project_keys: HashSet<String> = HashSet::new();
    project_keys.insert(key(&record.path));
    for extra in &record.folders {
        project_keys.insert(key(extra));
    }
    for session in &sessions {
        if !sessions_map.contains_key(&session.id) {
            continue;
        }
        if project_keys.contains(&key(&session.project_path))
            || session
                .project_owner
                .as_deref()
                .is_some_and(|o| project_keys.contains(&key(o)))
        {
            return Err("session_busy");
        }
    }
    Ok(())
}

fn resolve_folder_key(profile: &Path, project_path: &str) -> ResultOf<String> {
    let canonical = repositories::canonicalize_existing_dir(project_path)
        .unwrap_or_else(|| project_path.to_owned());
    let target_key = key(&canonical);
    let sessions_store = Index::sessions(profile)?;
    if let Some(arr) = sessions_store
        .value
        .get("sessions")
        .and_then(Value::as_array)
    {
        for item in arr {
            let Some(wt) = item.get("worktree").and_then(Value::as_object) else {
                continue;
            };
            let Some(wt_path) = wt
                .get("path")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(session_project) = item
                .get("projectPath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let matches_path = key(wt_path) == target_key;
            let matches_cwd = wt
                .get("cwd")
                .and_then(Value::as_str)
                .is_some_and(|c| !c.is_empty() && key(c) == target_key);
            let matches_repos = wt
                .get("repositories")
                .and_then(Value::as_array)
                .filter(|repos| !repos.is_empty())
                .is_some_and(|repos| {
                    is_inside(&canonical, wt_path, HOST_IS_WINDOWS)
                        || repos.iter().any(|repo| {
                            repo.get("path").and_then(Value::as_str).is_some_and(|rp| {
                                key(rp) == target_key || is_inside(&canonical, rp, HOST_IS_WINDOWS)
                            })
                        })
                });
            if matches_path || matches_cwd || matches_repos {
                return Ok(key(session_project));
            }
        }
    }
    Ok(target_key)
}

fn inspect_project_mcp(profile: &Path, project_path: &str) -> ResultOf<Value> {
    let folder_key = resolve_folder_key(profile, project_path)?;
    let servers = folder_servers(project_path)?;
    let mcp_store = ConsentFile::load(profile, "project-mcp.json", PROJECT_MCP_VERSION)?;
    let hooks_store = ConsentFile::load(profile, "project-hooks.json", PROJECT_HOOKS_VERSION)?;
    Ok(build_mcp_overview(
        project_path,
        &folder_key,
        &servers,
        &mcp_store.value,
        &hooks_store.value,
    ))
}

fn peek_mcp_allowed(
    folder_entry: Option<&Map<String, Value>>,
    server: &FolderServer,
) -> Option<bool> {
    let entry = folder_entry?;
    if let Some(servers) = entry.get("servers").and_then(Value::as_object)
        && let Some(allowed) = servers.get(&server.digest).and_then(Value::as_bool)
    {
        return Some(allowed);
    }
    if let Some(earlier) = entry.get("earlier").and_then(Value::as_object)
        && let Some(allowed) = earlier.get(&server.names_digest).and_then(Value::as_bool)
    {
        return Some(allowed);
    }
    if let Some(named) = entry.get("named").and_then(Value::as_object) {
        if named
            .get("skip")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(server.name.as_str())))
        {
            return Some(false);
        }
        if named
            .get("use")
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(server.name.as_str())))
        {
            return Some(true);
        }
    }
    if entry.get("all").and_then(Value::as_bool) == Some(true) {
        return Some(true);
    }
    None
}

fn summarize_folder_consent(
    mcp_entry: Option<&Map<String, Value>>,
    hooks_entry: Option<&Map<String, Value>>,
) -> Option<&'static str> {
    let mut allowed_count = 0usize;
    let mut skipped_count = 0usize;
    let mut all = false;

    if let Some(mcp) = mcp_entry {
        if mcp.get("all").and_then(Value::as_bool) == Some(true) {
            all = true;
        }
        for map_key in ["servers", "earlier"] {
            if let Some(map) = mcp.get(map_key).and_then(Value::as_object) {
                for val in map.values() {
                    if let Some(allowed) = val.as_bool() {
                        if allowed {
                            allowed_count += 1;
                        } else {
                            skipped_count += 1;
                        }
                    }
                }
            }
        }
        if let Some(named) = mcp.get("named").and_then(Value::as_object) {
            if let Some(arr) = named.get("use").and_then(Value::as_array) {
                allowed_count += arr.iter().filter(|v| v.is_string()).count();
            }
            if let Some(arr) = named.get("skip").and_then(Value::as_array) {
                skipped_count += arr.iter().filter(|v| v.is_string()).count();
            }
        }
    }

    if let Some(hooks) = hooks_entry {
        for entry in hooks.values() {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            match obj.get("decision").and_then(Value::as_str) {
                Some("all") => {
                    all = true;
                    allowed_count += 1;
                }
                Some("use") if obj.get("digest").is_some_and(Value::is_string) => {
                    allowed_count += 1;
                }
                Some("skip") => {
                    skipped_count += 1;
                }
                _ => {}
            }
        }
    }

    let has_allowed = all || allowed_count > 0;
    let has_skipped = skipped_count > 0;
    if !has_allowed && !has_skipped {
        None
    } else if has_skipped && has_allowed {
        Some("mixed")
    } else if has_skipped {
        Some("skipped")
    } else {
        Some("allowed")
    }
}

fn build_mcp_overview(
    project_path: &str,
    folder_key: &str,
    servers: &[FolderServer],
    mcp_value: &Value,
    hooks_value: &Value,
) -> Value {
    let mcp_entry = mcp_value
        .get("folders")
        .and_then(Value::as_object)
        .and_then(|f| f.get(folder_key))
        .and_then(Value::as_object);
    let hooks_entry = hooks_value
        .get("folders")
        .and_then(Value::as_object)
        .and_then(|f| f.get(folder_key))
        .and_then(Value::as_object);

    let folder_out = if is_absolute_path(folder_key, HOST_IS_WINDOWS) {
        folder_key
    } else {
        project_path
    };
    let root = Path::new(project_path);

    let mut declared = Vec::new();
    for server in servers {
        if server.name.trim().is_empty() {
            continue;
        }
        if declared.len() >= MAX_DECLARED_MCP {
            break;
        }
        let consent = match peek_mcp_allowed(mcp_entry, server) {
            Some(true) => "allowed",
            Some(false) => "skipped",
            None => "pending",
        };
        let primary_file = server
            .files
            .first()
            .map(String::as_str)
            .unwrap_or(".mcp.json");
        let resolved_file = root.join(primary_file);
        let file_path = resolved_file
            .to_str()
            .filter(|s| is_absolute_path(s, HOST_IS_WINDOWS))
            .unwrap_or(folder_out)
            .to_owned();
        let files: Vec<Value> = server
            .files
            .iter()
            .filter(|f| !f.trim().is_empty())
            .take(MAX_DECLARED_FILES)
            .map(|f| Value::String(sanitize_browse_label(f, f)))
            .collect();
        declared.push(json!({
            "name": sanitize_browse_label(&server.name, "server"),
            "target": sanitize_browse_label(&server.target, ""),
            "files": files,
            "filePath": file_path,
            "consent": consent,
        }));
    }

    let consent_status = summarize_folder_consent(mcp_entry, hooks_entry);
    json!({
        "folder": folder_out,
        "declared": declared,
        "consentStatus": consent_status,
    })
}

fn allow_skipped_mcp(mcp_value: &mut Value, folder_key: &str) -> ResultOf<bool> {
    let folders = mcp_value
        .get_mut("folders")
        .and_then(Value::as_object_mut)
        .ok_or(FAILED)?;
    let Some(entry_val) = folders.get(folder_key) else {
        return Ok(false);
    };
    let Some(before) = entry_val.as_object() else {
        return Ok(false);
    };

    let has_skipped_servers = before
        .get("servers")
        .and_then(Value::as_object)
        .is_some_and(|m| m.values().any(|v| v == &Value::Bool(false)));
    let has_skipped_earlier = before
        .get("earlier")
        .and_then(Value::as_object)
        .is_some_and(|m| m.values().any(|v| v == &Value::Bool(false)));
    let has_skipped_named = before
        .get("named")
        .and_then(Value::as_object)
        .and_then(|n| n.get("skip"))
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(Value::is_string));
    if !has_skipped_servers && !has_skipped_earlier && !has_skipped_named {
        return Ok(false);
    }

    // Flip previously skipped entries to allowed without granting `all`,
    // preserving digest verification for future or modified servers.
    let mut after = Map::new();
    if before.get("all").and_then(Value::as_bool) == Some(true) {
        after.insert("all".to_owned(), Value::Bool(true));
    }
    let mut next_servers = Map::new();
    if let Some(servers) = before.get("servers").and_then(Value::as_object) {
        for (digest, val) in servers {
            if val.is_boolean() {
                next_servers.insert(digest.clone(), Value::Bool(true));
            }
        }
    }
    after.insert("servers".to_owned(), Value::Object(next_servers));

    if let Some(earlier) = before.get("earlier").and_then(Value::as_object) {
        let mut next_earlier = Map::new();
        for (digest, val) in earlier {
            if val.is_boolean() {
                next_earlier.insert(digest.clone(), Value::Bool(true));
            }
        }
        if !next_earlier.is_empty() {
            after.insert("earlier".to_owned(), Value::Object(next_earlier));
        }
    }

    if let Some(named) = before.get("named").and_then(Value::as_object) {
        let mut use_list = Vec::new();
        let mut seen = HashSet::new();
        for field in ["use", "skip"] {
            if let Some(arr) = named.get(field).and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str()
                        && seen.insert(s.to_owned())
                    {
                        use_list.push(Value::String(s.to_owned()));
                    }
                }
            }
        }
        if !use_list.is_empty() {
            after.insert("named".to_owned(), json!({ "use": use_list, "skip": [] }));
        }
    }

    folders.insert(folder_key.to_owned(), Value::Object(after));
    Ok(true)
}

fn allow_skipped_hooks(hooks_value: &mut Value, folder_key: &str) -> ResultOf<bool> {
    let folders = hooks_value
        .get_mut("folders")
        .and_then(Value::as_object_mut)
        .ok_or(FAILED)?;
    let Some(entry_val) = folders.get(folder_key) else {
        return Ok(false);
    };
    let Some(before) = entry_val.as_object() else {
        return Ok(false);
    };

    let mut changed = false;
    let mut next_harnesses = Map::new();
    for (harness, val) in before {
        let Some(obj) = val.as_object() else {
            continue;
        };
        let decision = obj.get("decision").and_then(Value::as_str);
        if decision == Some("skip") {
            changed = true;
            if let Some(digest) = obj.get("digest").and_then(Value::as_str) {
                next_harnesses.insert(
                    harness.clone(),
                    json!({ "decision": "use", "digest": digest }),
                );
            }
            // Legacy digest-less `skip` entries are dropped so next attach asks with actual content.
        } else if decision == Some("all")
            || (decision == Some("use") && obj.get("digest").is_some_and(Value::is_string))
        {
            next_harnesses.insert(harness.clone(), val.clone());
        }
    }
    if !changed {
        return Ok(false);
    }
    if next_harnesses.is_empty() {
        folders.remove(folder_key);
    } else {
        folders.insert(folder_key.to_owned(), Value::Object(next_harnesses));
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// Project MCP config scanning & exact digest parity (`folderServers`)
// ---------------------------------------------------------------------------

struct FolderServer {
    name: String,
    target: String,
    digest: String,
    names_digest: String,
    files: Vec<String>,
}

enum ParsedMcpSpec {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Http {
        transport: &'static str,
        url: String,
        headers: Vec<(String, String)>,
    },
}

struct ConfiguredMcp {
    name: String,
    spec: ParsedMcpSpec,
}

fn has_ancestor_mcp_json(root: &Path) -> bool {
    let mut current = root.parent();
    while let Some(dir) = current {
        if fs::symlink_metadata(dir.join(".mcp.json")).is_ok() {
            return true;
        }
        let next = dir.parent();
        if next == Some(dir) {
            break;
        }
        current = next;
    }
    false
}

enum LocalConfigRead {
    Missing,
    Content(String),
    Unreadable,
}

fn read_project_config_file(path: &Path, real_root: &Path) -> ResultOf<LocalConfigRead> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(LocalConfigRead::Missing),
        Err(_) => return Ok(LocalConfigRead::Unreadable),
    }
    let Ok(real) = fs::canonicalize(path) else {
        return Ok(LocalConfigRead::Unreadable);
    };
    // Refuse reading any symlink target outside the authorized project root.
    if real == real_root || real.strip_prefix(real_root).is_err() {
        return Err(RESTRICTED);
    }
    let Ok(lmeta) = fs::symlink_metadata(&real) else {
        return Ok(LocalConfigRead::Unreadable);
    };
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_file() || lmeta.len() > MAX_CONFIG_BYTES {
        return Ok(LocalConfigRead::Unreadable);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let Ok(file) = opts.open(&real) else {
        return Ok(LocalConfigRead::Unreadable);
    };
    let Ok(meta) = file.metadata() else {
        return Ok(LocalConfigRead::Unreadable);
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_CONFIG_BYTES {
        return Ok(LocalConfigRead::Unreadable);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.dev() != lmeta.dev() || meta.ino() != lmeta.ino() {
            return Ok(LocalConfigRead::Unreadable);
        }
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    if file
        .take(MAX_CONFIG_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
        || buf.len() as u64 > MAX_CONFIG_BYTES
    {
        return Ok(LocalConfigRead::Unreadable);
    }
    Ok(LocalConfigRead::Content(
        String::from_utf8_lossy(&buf).into_owned(),
    ))
}

fn platform_rel_label(rel: &str) -> String {
    if HOST_IS_WINDOWS {
        rel.replace('/', "\\")
    } else {
        rel.to_owned()
    }
}

fn folder_servers(project_path: &str) -> ResultOf<Vec<FolderServer>> {
    let root = Path::new(project_path);
    let Ok(real_root) = fs::canonicalize(root) else {
        return Ok(Vec::new());
    };
    if !real_root.is_dir() {
        return Ok(Vec::new());
    }
    // Refuse reading unauthorized ancestor `.mcp.json` files outside the project handle.
    if has_ancestor_mcp_json(root) || (real_root != root && has_ancestor_mcp_json(&real_root)) {
        return Err(RESTRICTED);
    }

    let mut out: Vec<FolderServer> = Vec::new();
    let mut by_digest: HashMap<String, usize> = HashMap::new();
    let mut claude_names: HashSet<String> = HashSet::new();

    let mut add_server = |configured: ConfiguredMcp, rel_file: &str| {
        let digest = server_digest(&configured.spec);
        let rel = platform_rel_label(rel_file);
        if let Some(&idx) = by_digest.get(&digest) {
            if !out[idx].files.contains(&rel) {
                out[idx].files.push(rel);
            }
            return;
        }
        let target = clip_target(&target_of(&configured.spec));
        let names_digest = names_digest(&configured.spec);
        let idx = out.len();
        by_digest.insert(digest.clone(), idx);
        out.push(FolderServer {
            name: configured.name,
            target,
            digest,
            names_digest,
            files: vec![rel],
        });
    };

    if let LocalConfigRead::Content(text) =
        read_project_config_file(&root.join(".mcp.json"), &real_root)?
    {
        for server in parse_jsonc_mcp_servers(&text, ConfigFormat::Standard) {
            if claude_names.insert(server.name.clone()) {
                add_server(server, ".mcp.json");
            }
        }
    }

    for &(rel, format) in OTHER_PROJECT_FILES {
        let mut full = root.to_path_buf();
        for part in rel.split('/') {
            full.push(part);
        }
        match read_project_config_file(&full, &real_root)? {
            LocalConfigRead::Missing | LocalConfigRead::Unreadable => continue,
            LocalConfigRead::Content(text) => {
                let servers = if format == ConfigFormat::Toml {
                    parse_toml_mcp_servers(&text)
                } else {
                    parse_jsonc_mcp_servers(&text, format)
                };
                for server in servers {
                    add_server(server, rel);
                }
            }
        }
    }

    Ok(out)
}

fn cmp_utf16(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn sha256_json_hex(value: &Value) -> String {
    let serialized = serde_json::to_string(value).unwrap_or_default();
    let digest = Sha256::digest(serialized.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn server_digest(spec: &ParsedMcpSpec) -> String {
    match spec {
        ParsedMcpSpec::Stdio { command, args, env } => {
            let mut entries: Vec<(&str, &str)> =
                env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            entries.sort_by(|a, b| cmp_utf16(a.0, b.0));
            let pairs: Vec<Value> = entries.into_iter().map(|(k, v)| json!([k, v])).collect();
            sha256_json_hex(&json!(["stdio", command, args, pairs]))
        }
        ParsedMcpSpec::Http {
            transport,
            url,
            headers,
        } => {
            let mut entries: Vec<(&str, &str)> = headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            entries.sort_by(|a, b| cmp_utf16(a.0, b.0));
            let pairs: Vec<Value> = entries.into_iter().map(|(k, v)| json!([k, v])).collect();
            sha256_json_hex(&json!(["http", transport, url, pairs]))
        }
    }
}

fn names_digest(spec: &ParsedMcpSpec) -> String {
    match spec {
        ParsedMcpSpec::Stdio { command, args, env } => {
            let mut names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
            names.sort_by(|a, b| cmp_utf16(a, b));
            sha256_json_hex(&json!(["stdio", command, args, names]))
        }
        ParsedMcpSpec::Http {
            transport,
            url,
            headers,
        } => {
            let mut names: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
            names.sort_by(|a, b| cmp_utf16(a, b));
            sha256_json_hex(&json!(["http", transport, url, names]))
        }
    }
}

fn target_of(spec: &ParsedMcpSpec) -> String {
    match spec {
        ParsedMcpSpec::Stdio { command, args, .. } => {
            let mut parts = Vec::with_capacity(1 + args.len());
            parts.push(command.as_str());
            for arg in args {
                parts.push(arg.as_str());
            }
            parts.join(" ")
        }
        ParsedMcpSpec::Http { url, .. } => url.clone(),
    }
}

fn clip_target(text: &str) -> String {
    if utf16_len(text) <= TARGET_CHARS {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if units + len > TARGET_CHARS - 1 {
            break;
        }
        out.push(ch);
        units += len;
    }
    out.push('\u{2026}');
    out
}

// ---------------------------------------------------------------------------
// JSONC parser & server entry extraction
// ---------------------------------------------------------------------------

fn strip_jsonc(input: &str) -> String {
    let text = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = text.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut in_string = false;
    while i < bytes.len() {
        if in_string {
            let b = bytes[i];
            no_comments.push(b);
            i += 1;
            if b == b'\\' && i < bytes.len() {
                no_comments.push(bytes[i]);
                i += 1;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if bytes[i] == b'"' {
            in_string = true;
            no_comments.push(b'"');
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'/' {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                    i += 1;
                }
                continue;
            }
            if bytes[i + 1] == b'*' {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                continue;
            }
        }
        no_comments.push(bytes[i]);
        i += 1;
    }

    // Strip trailing commas before `}` or `]` outside strings.
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    let mut str_mode = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if str_mode {
            out.push(b);
            j += 1;
            if b == b'\\' && j < no_comments.len() {
                out.push(no_comments[j]);
                j += 1;
            } else if b == b'"' {
                str_mode = false;
            }
            continue;
        }
        if b == b'"' {
            str_mode = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && (no_comments[k] == b'}' || no_comments[k] == b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

fn coalesce<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    match a {
        Some(v) if !v.is_null() => Some(v),
        _ => b,
    }
}

fn is_env_ident(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_valid_http_mcp_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) || has_control_char(trimmed) {
        return false;
    }
    let rest = if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        &trimmed[7..]
    } else if trimmed.len() >= 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        &trimmed[8..]
    } else {
        return false;
    };
    let authority_end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            return false;
        };
        let ipv6 = &after_open[..close];
        if ipv6.is_empty() {
            return false;
        }
        let after_bracket = &after_open[close + 1..];
        if !after_bracket.is_empty() {
            let Some(port) = after_bracket.strip_prefix(':') else {
                return false;
            };
            if port.is_empty() || port.parse::<u16>().is_err() {
                return false;
            }
        }
        ipv6
    } else {
        match authority.rsplit_once(':') {
            Some((h, port)) => {
                if port.is_empty() || port.parse::<u16>().is_err() {
                    return false;
                }
                h
            }
            None => authority,
        }
    };
    !host.is_empty()
}

fn extract_string_map(val: Option<&Value>) -> Result<Vec<(String, String)>, ()> {
    let Some(val) = val else {
        return Ok(Vec::new());
    };
    let Some(obj) = val.as_object() else {
        return Err(());
    };
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let Some(s) = v.as_str() else {
            return Err(());
        };
        out.push((k.clone(), s.to_owned()));
    }
    Ok(out)
}

fn dedup_kv(values: Vec<(String, String)>, case_insensitive: bool) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::with_capacity(values.len());
    let mut index: HashMap<String, usize> = HashMap::with_capacity(values.len());
    for (name, value) in values {
        let key = if case_insensitive {
            name.to_lowercase()
        } else {
            name.clone()
        };
        if let Some(&slot) = index.get(&key) {
            out[slot] = (name, value);
        } else {
            let slot = out.len();
            index.insert(key, slot);
            out.push((name, value));
        }
    }
    out
}

fn is_truthy_json(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn transform_zed_entry(raw: &Value) -> Option<Value> {
    let server = raw.as_object()?;
    if server.get("source").and_then(Value::as_str) == Some("extension")
        && !server.get("command").is_some_and(is_truthy_json)
        && !server.get("url").is_some_and(is_truthy_json)
    {
        return Some(json!({ "enabled": false }));
    }
    let settings = server.get("settings").and_then(Value::as_object)?;
    let mut merged = settings.clone();
    for (k, v) in server {
        merged.insert(k.clone(), v.clone());
    }
    Some(Value::Object(merged))
}

fn extract_configured_mcp(name: &str, raw: &Value) -> Result<Option<ConfiguredMcp>, ()> {
    let Some(server) = raw.as_object() else {
        return Err(());
    };
    if server.get("enabled").and_then(Value::as_bool) == Some(false)
        || server.get("disabled").and_then(Value::as_bool) == Some(true)
    {
        return Ok(None);
    }

    let url_val = coalesce(
        coalesce(server.get("url"), server.get("httpUrl")),
        server.get("serverUrl"),
    );
    if let Some(url) = url_val.and_then(Value::as_str) {
        if !is_valid_http_mcp_url(url) {
            return Err(());
        }
        let mut references = Vec::new();
        for (header, variable) in extract_string_map(server.get("env_http_headers"))? {
            if !is_env_ident(&variable) {
                return Err(());
            }
            references.push((header, format!("${{{variable}}}")));
        }
        if let Some(bearer_val) = server.get("bearer_token_env_var") {
            let Some(bearer) = bearer_val.as_str() else {
                return Err(());
            };
            if !is_env_ident(bearer) {
                return Err(());
            }
            references.push(("Authorization".to_owned(), format!("Bearer ${{{bearer}}}")));
        }
        let mut combined = extract_string_map(server.get("headers"))?;
        combined.extend(extract_string_map(server.get("http_headers"))?);
        combined.extend(references);
        let headers = dedup_kv(combined, true);
        let is_sse = server.get("type").and_then(Value::as_str) == Some("sse")
            || server.get("transport").and_then(Value::as_str) == Some("sse");
        return Ok(Some(ConfiguredMcp {
            name: name.to_owned(),
            spec: ParsedMcpSpec::Http {
                transport: if is_sse { "sse" } else { "streamable-http" },
                url: url.to_owned(),
                headers,
            },
        }));
    }

    let command_field = server.get("command");
    let command_obj = command_field.and_then(Value::as_object);
    let command_words = command_field.and_then(Value::as_array);
    let command_val = coalesce(
        coalesce(
            command_obj.and_then(|o| o.get("path")),
            command_words.and_then(|w| w.first()),
        ),
        command_field,
    );
    let Some(command) = command_val.and_then(Value::as_str) else {
        return Err(());
    };
    if command.trim().is_empty() {
        return Err(());
    }

    let args = if let Some(words) = command_words {
        let mut out = Vec::with_capacity(words.len().saturating_sub(1));
        for item in words.iter().skip(1) {
            let Some(s) = item.as_str() else {
                return Err(());
            };
            out.push(s.to_owned());
        }
        out
    } else {
        let args_val = coalesce(command_obj.and_then(|o| o.get("args")), server.get("args"));
        match args_val {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => {
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(s) = item.as_str() else {
                        return Err(());
                    };
                    out.push(s.to_owned());
                }
                out
            }
            Some(_) => return Err(()),
        }
    };

    let env_val = coalesce(
        coalesce(command_obj.and_then(|o| o.get("env")), server.get("env")),
        server.get("environment"),
    );
    let env = dedup_kv(extract_string_map(env_val)?, false);
    Ok(Some(ConfiguredMcp {
        name: name.to_owned(),
        spec: ParsedMcpSpec::Stdio {
            command: command.to_owned(),
            args,
            env,
        },
    }))
}

fn parse_jsonc_mcp_servers(text: &str, format: ConfigFormat) -> Vec<ConfiguredMcp> {
    let cleaned = strip_jsonc(text);
    if cleaned.trim().is_empty() {
        return Vec::new();
    }
    let Ok(Value::Object(config)) = serde_json::from_str::<Value>(&cleaned) else {
        return Vec::new();
    };
    let table_val = match format {
        ConfigFormat::Standard => coalesce(config.get("mcpServers"), config.get("servers")),
        ConfigFormat::Vscode => coalesce(config.get("servers"), config.get("mcpServers")),
        ConfigFormat::Opencode => {
            let mcp = config.get("mcp");
            match mcp.and_then(Value::as_object) {
                Some(mcp_obj) => coalesce(mcp_obj.get("servers"), mcp),
                None => mcp,
            }
        }
        ConfigFormat::Zed => config.get("context_servers"),
        ConfigFormat::Toml => return Vec::new(),
    };
    let Some(table) = table_val.and_then(Value::as_object) else {
        return Vec::new();
    };
    let is_zed = format == ConfigFormat::Zed;
    let mut out = Vec::new();
    for (name, raw) in table {
        let transformed = if is_zed {
            transform_zed_entry(raw)
        } else {
            None
        };
        let entry = transformed.as_ref().unwrap_or(raw);
        if let Ok(Some(server)) = extract_configured_mcp(name, entry) {
            out.push(server);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// TOML parser for Codex, Grok and Trae project configs
// ---------------------------------------------------------------------------

enum TomlNode {
    Bool(bool),
    Str(String),
    Array(Vec<TomlNode>),
    Table(Vec<(String, TomlNode)>),
    Other,
}

impl<'de> serde::Deserialize<'de> for TomlNode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct NodeVisitor;

        impl<'de> serde::de::Visitor<'de> for NodeVisitor {
            type Value = TomlNode;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a TOML value")
            }

            fn visit_bool<E>(self, v: bool) -> Result<Self::Value, E> {
                Ok(TomlNode::Bool(v))
            }

            fn visit_i64<E>(self, _v: i64) -> Result<Self::Value, E> {
                Ok(TomlNode::Other)
            }

            fn visit_u64<E>(self, _v: u64) -> Result<Self::Value, E> {
                Ok(TomlNode::Other)
            }

            fn visit_f64<E>(self, _v: f64) -> Result<Self::Value, E> {
                Ok(TomlNode::Other)
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(TomlNode::Str(v.to_owned()))
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(TomlNode::Str(v))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(TomlNode::Array(items))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut entries = Vec::new();
                while let Some((k, v)) = map.next_entry::<String, TomlNode>()? {
                    entries.push((k, v));
                }
                // `toml` represents datetimes as a single-field private map.
                if entries.len() == 1 && entries[0].0 == "$__toml_private_datetime" {
                    return Ok(TomlNode::Other);
                }
                Ok(TomlNode::Table(entries))
            }
        }

        deserializer.deserialize_any(NodeVisitor)
    }
}

fn toml_node_to_json(node: &TomlNode) -> Value {
    match node {
        TomlNode::Bool(b) => Value::Bool(*b),
        TomlNode::Str(s) => Value::String(s.clone()),
        TomlNode::Array(items) => Value::Array(items.iter().map(toml_node_to_json).collect()),
        TomlNode::Table(entries) => {
            let mut map = Map::with_capacity(entries.len());
            for (k, v) in entries {
                map.insert(k.clone(), toml_node_to_json(v));
            }
            Value::Object(map)
        }
        // Non-null sentinel so numbers and datetimes are never treated as null/absent.
        TomlNode::Other => Value::Number(Number::from(0u64)),
    }
}

fn parse_toml_mcp_servers(text: &str) -> Vec<ConfiguredMcp> {
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    if content.trim().is_empty() {
        return Vec::new();
    }
    let Ok(TomlNode::Table(root)) = toml::from_str::<TomlNode>(content) else {
        return Vec::new();
    };
    let Some((_, mcp_servers)) = root.iter().find(|(k, _)| k == "mcp_servers") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match mcp_servers {
        TomlNode::Table(entries) => {
            for (name, raw) in entries {
                let json_val = toml_node_to_json(raw);
                if let Ok(Some(server)) = extract_configured_mcp(name, &json_val) {
                    out.push(server);
                }
            }
        }
        TomlNode::Array(items) => {
            for raw in items {
                let TomlNode::Table(fields) = raw else {
                    continue;
                };
                let Some((_, TomlNode::Str(name))) = fields.iter().find(|(k, _)| k == "name")
                else {
                    continue;
                };
                let json_val = toml_node_to_json(raw);
                if let Ok(Some(server)) = extract_configured_mcp(name, &json_val) {
                    out.push(server);
                }
            }
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canon_dir(path: &Path) -> String {
        repositories::canonicalize_existing_dir(path.to_str().unwrap())
            .unwrap_or_else(|| path.to_str().unwrap().to_owned())
    }

    struct McpFixture {
        _dir: tempfile::TempDir,
        profile: PathBuf,
        project: String,
        folder_key: String,
        records: Vec<ProjectRecord>,
        handles: Vec<(String, String)>,
    }

    impl McpFixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let root = PathBuf::from(canon_dir(dir.path()));
            let profile = root.join("profile");
            let project_dir = root.join("alpha");
            fs::create_dir_all(profile.join("state")).unwrap();
            fs::create_dir_all(&project_dir).unwrap();
            let project = canon_dir(&project_dir);
            let projects_json = json!({
                "version": 1,
                "projects": [{
                    "name": "Alpha",
                    "path": project,
                    "addedAt": 10,
                    "lastOpenedAt": 10
                }]
            });
            fs::write(
                profile.join("state").join("projects.json"),
                projects_json.to_string(),
            )
            .unwrap();
            let records = parse_projects_file(&projects_json, HOST_IS_WINDOWS)
                .unwrap()
                .projects;
            let folder_key = key(&project);
            Self {
                _dir: dir,
                profile,
                project: project.clone(),
                folder_key,
                records,
                handles: vec![(project, "h-alpha".to_owned())],
            }
        }

        fn call(&self, request: Value) -> ResultOf<Value> {
            execute(&self.profile, &request, &self.records, &self.handles)
        }
    }

    #[test]
    fn mcp_inspect_toggle_and_allow_config_preserve_trust_and_redact_secrets() {
        let f = McpFixture::new();
        let secret = "sk-super-secret-mcp-token-8821";
        let env_secret = "ghp_0123456789abcdef0123456789abcdef";

        // Declared server in .mcp.json and duplicated in .cursor/mcp.json + OpenCode JSONC.
        fs::write(
            Path::new(&f.project).join(".mcp.json"),
            json!({
                "mcpServers": {
                    "local-fs": {
                        "command": "npx",
                        "args": ["@mcp/fs", "--token", secret],
                        "env": { "API_KEY": env_secret }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        let cursor_dir = Path::new(&f.project).join(".cursor");
        fs::create_dir_all(&cursor_dir).unwrap();
        fs::write(
            cursor_dir.join("mcp.json"),
            json!({
                "mcpServers": {
                    "same-fs": {
                        "command": "npx",
                        "args": ["@mcp/fs", "--token", secret],
                        "env": { "API_KEY": env_secret }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        fs::write(
            Path::new(&f.project).join("opencode.jsonc"),
            "{\n  // comment\n  \"mcp\": {\n    \"oc\": { \"type\": \"local\", \"command\": [\"x\"], },\n  },\n}\n",
        )
        .unwrap();

        // Compute expected digest for local-fs and mark it skipped in project-mcp.json.
        let local_digest = server_digest(&ParsedMcpSpec::Stdio {
            command: "npx".to_owned(),
            args: vec![
                "@mcp/fs".to_owned(),
                "--token".to_owned(),
                secret.to_owned(),
            ],
            env: vec![("API_KEY".to_owned(), env_secret.to_owned())],
        });
        let mut mcp_servers = Map::new();
        mcp_servers.insert(local_digest.clone(), Value::Bool(false));
        let mut mcp_folders = Map::new();
        mcp_folders.insert(f.folder_key.clone(), json!({ "servers": mcp_servers }));
        fs::write(
            f.profile.join("state").join("project-mcp.json"),
            json!({ "version": 3, "folders": mcp_folders }).to_string(),
        )
        .unwrap();
        let mut hook_folders = Map::new();
        hook_folders.insert(
            f.folder_key.clone(),
            json!({
                "claude-code": { "decision": "skip", "digest": "abc123" },
                "legacy": { "decision": "skip" }
            }),
        );
        fs::write(
            f.profile.join("state").join("project-hooks.json"),
            json!({ "version": 2, "folders": hook_folders }).to_string(),
        )
        .unwrap();

        fs::write(
            f.profile.join("settings.json"),
            json!({
                "version": 1,
                "marketplace": {
                    "mcp": [
                        {
                            "id": "manual:11111111-1111-4111-8111-111111111111",
                            "name": "linear",
                            "title": "Linear",
                            "source": "manual",
                            "version": null,
                            "agents": "all",
                            "on": true,
                            "spec": {
                                "type": "http",
                                "transport": "streamable-http",
                                "url": "https://mcp.linear.app/sse",
                                "headers": [{ "name": "Authorization", "value": format!("Bearer {secret}") }]
                            }
                        },
                        {
                            "id": "manual:22222222-2222-4222-8222-222222222222",
                            "name": "disabled-srv",
                            "title": "Disabled",
                            "source": "manual",
                            "version": null,
                            "agents": "all",
                            "on": false,
                            "spec": { "type": "stdio", "command": "npx", "args": ["disabled-srv"], "env": [] }
                        },
                        {
                            "id": "plugin:p0123456789ab:mcp",
                            "name": "plug-mcp",
                            "title": "Plugin MCP",
                            "source": "plugin",
                            "version": "1.0.0",
                            "agents": "all",
                            "on": true,
                            "spec": { "type": "stdio", "command": "npx", "args": ["plug-mcp"], "env": [] }
                        }
                    ]
                }
            })
            .to_string(),
        )
        .unwrap();

        // 1. Inspect project MCP.
        let reply = f
            .call(json!({"action": "mcp", "handle": "h-alpha"}))
            .unwrap();
        let text = reply.to_string();
        assert!(!text.contains(secret), "header/arg secret must never leak");
        assert!(!text.contains(env_secret), "env secret must never leak");
        assert_eq!(reply["action"], "mcp");
        assert_eq!(reply["managedSupported"], true);
        assert_eq!(reply["overview"]["consentStatus"], "skipped");

        let declared = reply["overview"]["declared"].as_array().unwrap();
        assert_eq!(declared.len(), 2);
        assert_eq!(declared[0]["name"], "local-fs");
        assert_eq!(declared[0]["consent"], "skipped");
        assert_eq!(declared[0]["files"].as_array().unwrap().len(), 2);
        assert_eq!(declared[1]["name"], "oc");
        assert_eq!(declared[1]["consent"], "pending");

        let managed = reply["managed"].as_array().unwrap();
        assert_eq!(managed.len(), 2);
        assert_eq!(
            managed[0]["id"],
            "manual:11111111-1111-4111-8111-111111111111"
        );
        assert_eq!(managed[0]["active"], true);
        assert_eq!(managed[0]["scope"], "global");
        assert_eq!(managed[0]["endpoint"], "https://mcp.linear.app/sse");
        assert_eq!(
            managed[1]["id"],
            "manual:22222222-2222-4222-8222-222222222222"
        );
        assert_eq!(managed[1]["scope"], "disabled-global");
        assert_eq!(managed[1]["canToggle"], false);

        // 2. Toggle managed server off and back on; disabled server rejects.
        let off = f
            .call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": false
            }))
            .unwrap();
        assert_eq!(off["managed"][0]["active"], false);
        assert_eq!(off["managed"][0]["scope"], "disabled-project");
        let saved: Value =
            serde_json::from_slice(&fs::read(f.profile.join("settings.json")).unwrap()).unwrap();
        assert_eq!(
            saved["marketplace"]["mcp"][0]["projects"],
            json!({"mode": "except", "paths": [f.project]})
        );

        let on = f
            .call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": true
            }))
            .unwrap();
        assert_eq!(on["managed"][0]["active"], true);
        assert_eq!(on["managed"][0]["scope"], "global");
        let saved_on: Value =
            serde_json::from_slice(&fs::read(f.profile.join("settings.json")).unwrap()).unwrap();
        assert!(saved_on["marketplace"]["mcp"][0].get("projects").is_none());

        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:22222222-2222-4222-8222-222222222222",
                "enabled": true
            })),
            Err(RESTRICTED)
        );
        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "plugin:p0123456789ab:mcp",
                "enabled": false
            })),
            Err("not_found")
        );

        // 3. allowMcpConfig flips skipped decisions without granting `all`,
        //    and drops legacy digest-less hook skips.
        let allowed = f
            .call(json!({"action": "allowMcpConfig", "handle": "h-alpha"}))
            .unwrap();
        assert_eq!(allowed["action"], "allowMcpConfig");
        assert_eq!(allowed["overview"]["consentStatus"], "allowed");
        assert_eq!(allowed["overview"]["declared"][0]["consent"], "allowed");
        // Unanswered server `oc` remains pending (because `all` is NOT set).
        assert_eq!(allowed["overview"]["declared"][1]["consent"], "pending");

        let saved_mcp: Value = serde_json::from_slice(
            &fs::read(f.profile.join("state").join("project-mcp.json")).unwrap(),
        )
        .unwrap();
        assert!(saved_mcp["folders"][&f.folder_key].get("all").is_none());
        assert_eq!(
            saved_mcp["folders"][&f.folder_key]["servers"][&local_digest],
            true
        );

        let saved_hooks: Value = serde_json::from_slice(
            &fs::read(f.profile.join("state").join("project-hooks.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            saved_hooks["folders"][&f.folder_key]["claude-code"],
            json!({"decision": "use", "digest": "abc123"})
        );
        assert!(
            saved_hooks["folders"][&f.folder_key]
                .get("legacy")
                .is_none()
        );
    }

    fn seed_managed_settings(profile: &Path, secret: &str) {
        fs::write(
            profile.join("settings.json"),
            json!({
                "version": 1,
                "marketplace": {
                    "mcp": [{
                        "id": "manual:11111111-1111-4111-8111-111111111111",
                        "name": "linear",
                        "title": "Linear",
                        "source": "manual",
                        "version": null,
                        "agents": "all",
                        "on": true,
                        "spec": {
                            "type": "http",
                            "transport": "streamable-http",
                            "url": "https://mcp.linear.app/sse",
                            "headers": [{ "name": "Authorization", "value": format!("Bearer {secret}") }]
                        }
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();
    }

    fn try_symlink_file(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_file(target, link) {
                Ok(()) => true,
                Err(err)
                    if err.kind() == ErrorKind::PermissionDenied
                        || err.raw_os_error() == Some(1314) =>
                {
                    false
                }
                Err(err) => panic!("unexpected symlink_file error: {err}"),
            }
        }
    }

    fn try_symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_dir(target, link) {
                Ok(()) => true,
                Err(err)
                    if err.kind() == ErrorKind::PermissionDenied
                        || err.raw_os_error() == Some(1314) =>
                {
                    false
                }
                Err(err) => panic!("unexpected symlink_dir error: {err}"),
            }
        }
    }

    #[test]
    fn mcp_toml_codex_grok_and_trae_browse_toggle_allow_and_preserve_bytes() {
        let f = McpFixture::new();
        let codex_secret = "codex-project-secret-7712";
        let grok_secret = "grok-env-secret-9921";
        let managed_secret = "sk-managed-header-secret-5544";

        let codex_dir = Path::new(&f.project).join(".codex");
        let grok_dir = Path::new(&f.project).join(".grok");
        let trae_dir = Path::new(&f.project).join(".trae");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::create_dir_all(&grok_dir).unwrap();
        fs::create_dir_all(&trae_dir).unwrap();

        let codex_bytes = format!(
            "\u{feff}# Codex project config\n\
            model = \"gpt-5\"\n\
            decided_at = 2025-01-01T00:00:00Z\n\
            ratio = nan\n\n\
            [mcp_servers.web]\n\
            url = \"https://mcp.example/x\"\n\
            headers = {{ authorization = \"Bearer stale-secret-000\", \"X-Api-Key\" = \"old-val\" }}\n\
            http_headers = {{ \"x-api-key\" = \"{codex_secret}\" }}\n\
            env_http_headers = {{ \"X-Org\" = \"ORG_ID\" }}\n\
            bearer_token_env_var = \"MY_TOKEN\"\n\n\
            [mcp_servers.off]\n\
            enabled = false\n\
            command = \"ignored\"\n\n\
            [mcp_servers.events]\n\
            url = \"https://events.example/sse\"\n\
            transport = \"sse\"\n"
        );
        let grok_bytes = format!(
            "[mcp_servers.shared]\n\
            command = \"npx\"\n\
            args = [\"-y\", \"@mcp/db\"]\n\
            env = {{ DB_TOKEN = \"{grok_secret}\" }}\n"
        );
        let trae_bytes = "[[mcp_servers]]\n\
            name = \"trae-cli\"\n\
            command = \"second\"\n\
            args = [\"--mode\", \"safe\"]\n\n\
            [[mcp_servers]]\n\
            command = \"missing-name-skipped\"\n";
        let mcp_json_bytes = json!({
            "mcpServers": {
                "db": {
                    "command": "npx",
                    "args": ["-y", "@mcp/db"],
                    "env": { "DB_TOKEN": grok_secret }
                }
            }
        })
        .to_string();

        let codex_path = codex_dir.join("config.toml");
        let grok_path = grok_dir.join("config.toml");
        let trae_path = trae_dir.join("traecli.toml");
        let mcp_json_path = Path::new(&f.project).join(".mcp.json");
        fs::write(&codex_path, &codex_bytes).unwrap();
        fs::write(&grok_path, &grok_bytes).unwrap();
        fs::write(&trae_path, trae_bytes).unwrap();
        fs::write(&mcp_json_path, &mcp_json_bytes).unwrap();

        // Exact digest parity with TS `configuredMcp` + `serverDigest`:
        // `http_headers` overrides `headers` case-insensitively and `bearer_token_env_var`
        // overrides `authorization` as `Authorization: Bearer ${MY_TOKEN}`.
        let web_digest = server_digest(&ParsedMcpSpec::Http {
            transport: "streamable-http",
            url: "https://mcp.example/x".to_owned(),
            headers: vec![
                ("Authorization".to_owned(), "Bearer ${MY_TOKEN}".to_owned()),
                ("x-api-key".to_owned(), codex_secret.to_owned()),
                ("X-Org".to_owned(), "${ORG_ID}".to_owned()),
            ],
        });
        let sse_digest = server_digest(&ParsedMcpSpec::Http {
            transport: "sse",
            url: "https://events.example/sse".to_owned(),
            headers: Vec::new(),
        });
        assert_ne!(
            sse_digest,
            server_digest(&ParsedMcpSpec::Http {
                transport: "streamable-http",
                url: "https://events.example/sse".to_owned(),
                headers: Vec::new(),
            })
        );

        let mut mcp_servers = Map::new();
        mcp_servers.insert(web_digest.clone(), Value::Bool(false));
        let mut folders = Map::new();
        folders.insert(f.folder_key.clone(), json!({ "servers": mcp_servers }));
        fs::write(
            f.profile.join("state").join("project-mcp.json"),
            json!({ "version": 3, "folders": folders }).to_string(),
        )
        .unwrap();
        seed_managed_settings(&f.profile, managed_secret);

        let inspect = f
            .call(json!({"action": "mcp", "handle": "h-alpha"}))
            .unwrap();
        let inspect_text = inspect.to_string();
        assert!(!inspect_text.contains(codex_secret));
        assert!(!inspect_text.contains("stale-secret-000"));
        assert!(!inspect_text.contains(grok_secret));
        assert!(!inspect_text.contains(managed_secret));
        assert_eq!(inspect["overview"]["consentStatus"], "skipped");

        let declared = inspect["overview"]["declared"].as_array().unwrap();
        let by_name = |name: &str| {
            declared
                .iter()
                .find(|entry| entry["name"] == name)
                .unwrap_or_else(|| panic!("missing declared server {name}"))
        };
        assert_eq!(declared.len(), 4);

        let db = by_name("db");
        assert_eq!(
            db["files"],
            json!([".mcp.json", platform_rel_label(".grok/config.toml")])
        );
        assert_eq!(db["target"], "npx -y @mcp/db");
        assert_eq!(db["consent"], "pending");

        let web = by_name("web");
        assert_eq!(
            web["files"],
            json!([platform_rel_label(".codex/config.toml")])
        );
        assert_eq!(web["filePath"], codex_path.to_str().unwrap());
        assert_eq!(web["target"], "https://mcp.example/x");
        assert_eq!(web["consent"], "skipped");

        let events = by_name("events");
        assert_eq!(events["target"], "https://events.example/sse");
        assert_eq!(events["consent"], "pending");

        let trae = by_name("trae-cli");
        assert_eq!(
            trae["files"],
            json!([platform_rel_label(".trae/traecli.toml")])
        );
        assert_eq!(trae["filePath"], trae_path.to_str().unwrap());
        assert_eq!(trae["target"], "second --mode safe");
        assert_eq!(trae["consent"], "pending");

        // toggleMcp works with TOML configs present and preserves no-op file bytes.
        let before_noop = fs::read(f.profile.join("settings.json")).unwrap();
        let noop = f
            .call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": true
            }))
            .unwrap();
        assert_eq!(noop["managed"][0]["active"], true);
        assert_eq!(
            fs::read(f.profile.join("settings.json")).unwrap(),
            before_noop
        );

        let toggled = f
            .call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": false
            }))
            .unwrap();
        assert!(!toggled.to_string().contains(codex_secret));
        assert!(!toggled.to_string().contains(managed_secret));
        assert_eq!(toggled["managed"][0]["active"], false);
        assert_eq!(toggled["managed"][0]["scope"], "disabled-project");
        let saved_settings: Value =
            serde_json::from_slice(&fs::read(f.profile.join("settings.json")).unwrap()).unwrap();
        assert_eq!(
            saved_settings["marketplace"]["mcp"][0]["spec"]["headers"][0]["value"],
            format!("Bearer {managed_secret}")
        );

        // allowMcpConfig flips skipped Codex server without granting `all` to unanswered servers.
        let allowed = f
            .call(json!({"action": "allowMcpConfig", "handle": "h-alpha"}))
            .unwrap();
        assert!(!allowed.to_string().contains(codex_secret));
        assert_eq!(allowed["overview"]["consentStatus"], "allowed");
        let allowed_declared = allowed["overview"]["declared"].as_array().unwrap();
        assert_eq!(
            allowed_declared
                .iter()
                .find(|s| s["name"] == "web")
                .unwrap()["consent"],
            "allowed"
        );
        assert_eq!(
            allowed_declared
                .iter()
                .find(|s| s["name"] == "trae-cli")
                .unwrap()["consent"],
            "pending"
        );

        // Repeated allowMcpConfig is a no-op and preserves exact consent store bytes.
        let consent_after = fs::read(f.profile.join("state").join("project-mcp.json")).unwrap();
        let allowed_again = f
            .call(json!({"action": "allowMcpConfig", "handle": "h-alpha"}))
            .unwrap();
        assert_eq!(allowed_again["overview"]["consentStatus"], "allowed");
        assert_eq!(
            fs::read(f.profile.join("state").join("project-mcp.json")).unwrap(),
            consent_after
        );

        // Project config files are read-only: exact bytes preserved.
        assert_eq!(fs::read(&codex_path).unwrap(), codex_bytes.as_bytes());
        assert_eq!(fs::read(&grok_path).unwrap(), grok_bytes.as_bytes());
        assert_eq!(fs::read(&trae_path).unwrap(), trae_bytes.as_bytes());
        assert_eq!(fs::read(&mcp_json_path).unwrap(), mcp_json_bytes.as_bytes());
    }

    #[test]
    fn mcp_invalid_toml_and_malformed_entries_stay_safe_without_leaking() {
        let f = McpFixture::new();
        let secret = "sk-broken-toml-secret-value-99887766";

        // 1. Broken TOML syntax in .codex/config.toml does not fail browsing or leak raw lines.
        let codex_dir = Path::new(&f.project).join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("config.toml"),
            format!("[mcp_servers.broken\ntoken = \"{secret}\"\n"),
        )
        .unwrap();

        // 2. Non-table/non-array `mcp_servers` in .grok/config.toml yields 0 servers.
        let grok_dir = Path::new(&f.project).join(".grok");
        fs::create_dir_all(&grok_dir).unwrap();
        fs::write(grok_dir.join("config.toml"), "mcp_servers = 2025-01-01\n").unwrap();

        // 3. Malformed individual entries in .trae/traecli.toml are skipped while valid sibling stays.
        let trae_dir = Path::new(&f.project).join(".trae");
        fs::create_dir_all(&trae_dir).unwrap();
        fs::write(
            trae_dir.join("traecli.toml"),
            format!(
                "[mcp_servers.cred_url]\n\
                url = \"https://user:{secret}@evil.example/mcp\"\n\n\
                [mcp_servers.bad_env]\n\
                command = \"npx\"\n\
                env = {{ PORT = 8080 }}\n\n\
                [mcp_servers.bad_bearer]\n\
                url = \"https://mcp.example/ok\"\n\
                bearer_token_env_var = \"123INVALID\"\n\n\
                [mcp_servers.date_args]\n\
                command = \"npx\"\n\
                args = 2025-01-01\n\n\
                [mcp_servers.blank_cmd]\n\
                command = \"   \"\n\n\
                [mcp_servers.good]\n\
                command = \"npx\"\n\
                args = [\"good-srv\"]\n"
            ),
        )
        .unwrap();

        // 4. Directory at a config file path and >2 MiB config file are skipped safely.
        fs::create_dir_all(Path::new(&f.project).join("mcp.json")).unwrap();
        fs::write(
            Path::new(&f.project).join("opencode.json"),
            vec![b' '; (MAX_CONFIG_BYTES as usize) + 1],
        )
        .unwrap();

        let reply = f
            .call(json!({"action": "mcp", "handle": "h-alpha"}))
            .unwrap();
        let text = reply.to_string();
        assert!(!text.contains(secret));
        let declared = reply["overview"]["declared"].as_array().unwrap();
        assert_eq!(declared.len(), 1);
        assert_eq!(declared[0]["name"], "good");
        assert_eq!(declared[0]["target"], "npx good-srv");
    }

    #[test]
    fn mcp_migrations_newer_versions_and_malformed_managed_enforce_safety() {
        let f = McpFixture::new();
        seed_managed_settings(&f.profile, "sk-keep-secret-1234567890");
        let before_settings = fs::read(f.profile.join("settings.json")).unwrap();

        // Recoverable v2 project-mcp.json migrates natively to v3 in memory and on write.
        let v2_mcp = json!({"version": 2, "folders": { f.folder_key.clone(): { "servers": { "d1": false } } }}).to_string();
        fs::write(f.profile.join("state").join("project-mcp.json"), &v2_mcp).unwrap();
        let migrated_view = f
            .call(json!({"action": "mcp", "handle": "h-alpha"}))
            .unwrap();
        assert_eq!(migrated_view["overview"]["consentStatus"], "skipped");
        let allowed = f
            .call(json!({"action": "allowMcpConfig", "handle": "h-alpha"}))
            .unwrap();
        assert_eq!(allowed["overview"]["consentStatus"], "allowed");

        // Unsupported newer v4 project-mcp.json fails closed before writing settings.json or consent stores.
        let v4_mcp = json!({"version": 4, "folders": {}}).to_string();
        fs::write(f.profile.join("state").join("project-mcp.json"), &v4_mcp).unwrap();
        assert_eq!(
            f.call(json!({"action": "mcp", "handle": "h-alpha"})),
            Err(FAILED)
        );
        assert_eq!(
            f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
            Err(FAILED)
        );
        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": false
            })),
            Err(FAILED)
        );
        assert_eq!(
            fs::read(f.profile.join("settings.json")).unwrap(),
            before_settings
        );
        assert_eq!(
            fs::read_to_string(f.profile.join("state").join("project-mcp.json")).unwrap(),
            v4_mcp
        );

        // Malformed sibling server in settings.json must fail cleanly before mutating disk.
        let v3_skipped = json!({
            "version": 3,
            "folders": { f.folder_key.clone(): { "servers": { "d1": false } } }
        })
        .to_string();
        fs::write(
            f.profile.join("state").join("project-mcp.json"),
            &v3_skipped,
        )
        .unwrap();
        let bad_sibling_settings = json!({
            "version": 1,
            "marketplace": {
                "mcp": [
                    {
                        "id": "manual:11111111-1111-4111-8111-111111111111",
                        "name": "linear",
                        "title": "Linear",
                        "source": "manual",
                        "version": null,
                        "agents": "all",
                        "on": true,
                        "spec": { "type": "http", "transport": "streamable-http", "url": "https://mcp.linear.app/sse", "headers": [] }
                    },
                    {
                        "id": "manual:99999999-9999-4999-8999-999999999999",
                        "name": "corrupt-scope",
                        "title": "Corrupt",
                        "source": "manual",
                        "version": null,
                        "agents": "all",
                        "on": true,
                        "projects": { "mode": "bogus", "paths": [] },
                        "spec": { "type": "stdio", "command": "npx", "args": [], "env": [] }
                    }
                ]
            }
        })
        .to_string();
        fs::write(f.profile.join("settings.json"), &bad_sibling_settings).unwrap();

        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": false
            })),
            Err(FAILED)
        );
        assert_eq!(
            fs::read_to_string(f.profile.join("settings.json")).unwrap(),
            bad_sibling_settings
        );

        assert_eq!(
            f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
            Err(FAILED)
        );
        assert_eq!(
            fs::read_to_string(f.profile.join("state").join("project-mcp.json")).unwrap(),
            v3_skipped
        );
    }

    #[test]
    fn mcp_authorization_and_request_validation_preconditions() {
        let mut f = McpFixture::new();
        seed_managed_settings(&f.profile, "sk-auth-secret-1234567890");
        let before_settings = fs::read(f.profile.join("settings.json")).unwrap();

        // Unknown handle and extra fields fail before any mutation.
        assert_eq!(
            f.call(json!({"action": "mcp", "handle": "missing"})),
            Err("project_unavailable")
        );
        assert_eq!(
            f.call(json!({"action": "allowMcpConfig", "handle": "missing"})),
            Err("project_unavailable")
        );
        assert_eq!(
            f.call(json!({"action": "mcp", "handle": "h-alpha", "extra": true})),
            Err("unexpected_field")
        );
        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "   ",
                "enabled": false
            })),
            Err(INVALID)
        );
        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "bad\nid",
                "enabled": false
            })),
            Err(INVALID)
        );
        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": "yes"
            })),
            Err(INVALID)
        );

        // Archived project handle is rejected across all actions.
        f.records[0].archived_at = Some(99.0);
        assert_eq!(
            f.call(json!({"action": "mcp", "handle": "h-alpha"})),
            Err("project_unavailable")
        );
        assert_eq!(
            f.call(json!({
                "action": "toggleMcp",
                "handle": "h-alpha",
                "serverId": "manual:11111111-1111-4111-8111-111111111111",
                "enabled": false
            })),
            Err("project_unavailable")
        );
        assert_eq!(
            f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
            Err("project_unavailable")
        );
        assert_eq!(
            fs::read(f.profile.join("settings.json")).unwrap(),
            before_settings
        );
    }

    #[test]
    fn mcp_links_and_stale_revisions_enforce_preconditions() {
        let f = McpFixture::new();
        seed_managed_settings(&f.profile, "sk-link-secret-1234567890");
        let before_settings = fs::read(f.profile.join("settings.json")).unwrap();

        // 1. Stale SettingsDoc optimistic edit rejects with conflict and preserves newer disk bytes.
        let stale_settings = load_settings_doc(&f.profile).unwrap();
        let newer_settings = json!({
            "version": 1,
            "marketplace": { "mcp": [] },
            "general": { "marker": "concurrent-winner" }
        })
        .to_string();
        fs::write(f.profile.join("settings.json"), &newer_settings).unwrap();
        let mut stale_next = stale_settings.value.clone();
        stale_next["general"] = json!({ "marker": "stale-overwrite" });
        assert_eq!(
            save_settings_doc(&f.profile, &stale_settings, &stale_next),
            Err("conflict")
        );
        assert_eq!(
            fs::read_to_string(f.profile.join("settings.json")).unwrap(),
            newer_settings
        );
        fs::write(f.profile.join("settings.json"), &before_settings).unwrap();

        // 2. Stale ConsentFile and cross-file commit reject with conflict before touching disk.
        let initial_mcp = json!({
            "version": 3,
            "folders": { f.folder_key.clone(): { "servers": { "d1": false } } }
        })
        .to_string();
        let initial_hooks = json!({
            "version": 2,
            "folders": { f.folder_key.clone(): { "claude-code": { "decision": "skip", "digest": "h1" } } }
        })
        .to_string();
        fs::write(
            f.profile.join("state").join("project-mcp.json"),
            &initial_mcp,
        )
        .unwrap();
        fs::write(
            f.profile.join("state").join("project-hooks.json"),
            &initial_hooks,
        )
        .unwrap();

        let mut stale_mcp =
            ConsentFile::load(&f.profile, "project-mcp.json", PROJECT_MCP_VERSION).unwrap();
        let mut stale_hooks =
            ConsentFile::load(&f.profile, "project-hooks.json", PROJECT_HOOKS_VERSION).unwrap();
        assert!(allow_skipped_mcp(&mut stale_mcp.value, &f.folder_key).unwrap());
        assert!(allow_skipped_hooks(&mut stale_hooks.value, &f.folder_key).unwrap());

        // Competing update modifies project-hooks.json; cross-file commit must write NEITHER file.
        let competing_hooks = json!({
            "version": 2,
            "folders": { f.folder_key.clone(): { "claude-code": { "decision": "all" } } }
        })
        .to_string();
        fs::write(
            f.profile.join("state").join("project-hooks.json"),
            &competing_hooks,
        )
        .unwrap();
        assert_eq!(
            commit_allowed_consents(&f.profile, &stale_mcp, true, &stale_hooks, true),
            Err("conflict")
        );
        assert_eq!(
            fs::read_to_string(f.profile.join("state").join("project-mcp.json")).unwrap(),
            initial_mcp
        );
        assert_eq!(
            fs::read_to_string(f.profile.join("state").join("project-hooks.json")).unwrap(),
            competing_hooks
        );

        // 3. Symlink tests for TOML configs (escaping link, inside link, dangling link) and state links.
        let outside_dir = Path::new(&f.project).parent().unwrap().join("outside");
        fs::create_dir_all(&outside_dir).unwrap();
        let outside_toml = outside_dir.join("config.toml");
        fs::write(
            &outside_toml,
            "[mcp_servers.leaked]\ncommand = \"outside-cmd\"\n",
        )
        .unwrap();

        let codex_dir = Path::new(&f.project).join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        let escaping_link = codex_dir.join("config.toml");
        if try_symlink_file(&outside_toml, &escaping_link) {
            assert_eq!(
                f.call(json!({"action": "mcp", "handle": "h-alpha"})),
                Err(RESTRICTED)
            );
            assert_eq!(
                f.call(json!({
                    "action": "toggleMcp",
                    "handle": "h-alpha",
                    "serverId": "manual:11111111-1111-4111-8111-111111111111",
                    "enabled": false
                })),
                Err(RESTRICTED)
            );
            assert_eq!(
                f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
                Err(RESTRICTED)
            );
            assert_eq!(
                fs::read(f.profile.join("settings.json")).unwrap(),
                before_settings
            );
            fs::remove_file(&escaping_link).unwrap();

            // Inside-project symlink is allowed; dangling symlink is skipped safely.
            let inside_target = Path::new(&f.project).join("shared-codex.toml");
            fs::write(
                &inside_target,
                "[mcp_servers.inside]\ncommand = \"inside-cmd\"\n",
            )
            .unwrap();
            assert!(try_symlink_file(&inside_target, &escaping_link));
            let grok_dir = Path::new(&f.project).join(".grok");
            fs::create_dir_all(&grok_dir).unwrap();
            let dangling = grok_dir.join("config.toml");
            assert!(try_symlink_file(
                &outside_dir.join("does-not-exist.toml"),
                &dangling
            ));

            let reply = f
                .call(json!({"action": "mcp", "handle": "h-alpha"}))
                .unwrap();
            let declared = reply["overview"]["declared"].as_array().unwrap();
            assert_eq!(declared.len(), 1);
            assert_eq!(declared[0]["name"], "inside");
            fs::remove_file(&escaping_link).unwrap();
            fs::remove_file(&dangling).unwrap();
        }
        fs::remove_dir_all(&codex_dir).unwrap();

        // Escaping directory symlink `.codex -> outside` must fail closed before any write.
        if try_symlink_dir(&outside_dir, &codex_dir) {
            assert_eq!(
                f.call(json!({"action": "mcp", "handle": "h-alpha"})),
                Err(RESTRICTED)
            );
            assert_eq!(
                f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
                Err(RESTRICTED)
            );
            #[cfg(windows)]
            let _ = fs::remove_dir(&codex_dir);
            #[cfg(not(windows))]
            let _ = fs::remove_file(&codex_dir);
        }

        // Symlinked profile state file fails closed with host_start_failed.
        let outside_state = outside_dir.join("project-mcp.json");
        fs::write(&outside_state, &initial_mcp).unwrap();
        let state_mcp = f.profile.join("state").join("project-mcp.json");
        fs::remove_file(&state_mcp).unwrap();
        if try_symlink_file(&outside_state, &state_mcp) {
            assert_eq!(
                f.call(json!({"action": "mcp", "handle": "h-alpha"})),
                Err("host_start_failed")
            );
            assert_eq!(
                f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
                Err("host_start_failed")
            );
            fs::remove_file(&state_mcp).unwrap();
        }

        // Unix hardlinked consent file fails closed without modifying the aliased inode.
        #[cfg(unix)]
        {
            fs::write(&state_mcp, &initial_mcp).unwrap();
            let alias = outside_dir.join("hardlink-mcp.json");
            fs::hard_link(&state_mcp, &alias).unwrap();
            assert_eq!(
                f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
                Err(RESTRICTED)
            );
            assert_eq!(fs::read_to_string(&alias).unwrap(), initial_mcp);
        }
    }

    #[test]
    fn mcp_ancestor_config_refuses_reading_outside_project() {
        let f = McpFixture::new();
        let parent = Path::new(&f.project).parent().unwrap();
        fs::write(
            parent.join(".mcp.json"),
            json!({"mcpServers": {"parent-srv": {"command": "echo"}}}).to_string(),
        )
        .unwrap();
        assert_eq!(
            f.call(json!({"action": "mcp", "handle": "h-alpha"})),
            Err(RESTRICTED)
        );
        assert_eq!(
            f.call(json!({"action": "allowMcpConfig", "handle": "h-alpha"})),
            Err(RESTRICTED)
        );
    }
}
