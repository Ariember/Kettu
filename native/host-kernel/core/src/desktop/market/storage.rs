//! Safe on-disk persistence and read-only inspection for the local desktop `market` service.
//!
//! Reads `<profile>/settings.json`, `<profile>/state/market-skills.json`,
//! `<profile>/state/skill-usage.json`, `<profile>/state/market-skill-rollbacks.json`,
//! `<profile>/state/skill-terminal.json`, `<profile>/state/mcp-tools.json`,
//! `<profile>/state/mcp-terminal.json`, `<profile>/state/mcp-calls/*.jsonl`,
//! `<profile>/marketplace/skills/...`, `<profile>/marketplace/catalog/...`, and
//! `<profile>/avatar-packs/...` with strict symlink/reparse checks, size caps,
//! and atomic sibling-temp + fsync + retry-rename writes (`0o600` on Unix).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

use crate::desktop::agents::catalog::{find_harness, harness_of, is_agent_id};

use super::catalog::default_mcp_run;
use super::text::{
    MAX_FILE_PATH_CHARS, MAX_LICENSE_CHARS, MAX_SKILL_MD_BYTES, MAX_TOOL_CHARS, MAX_TOOLS,
    format_harness_label, has_forbidden_chars, is_kettu_builtin_group, is_real_agent,
    is_valid_avatar_pack_id, is_valid_skill_copy, is_valid_skill_name, kept_folder,
    safe_token_label, sanitize_plain_text, sanitize_skill_text, skill_repository_id,
};

pub(crate) const NEEDS_HOST: &str = "needs_host";
pub(crate) const REQUEST_FAILED: &str = "request_failed";

const SETTINGS_FILE_NAME: &str = "settings.json";
const MAX_SETTINGS_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STATE_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_AVATAR_MANIFEST_BYTES: u64 = 128 * 1024;
const MAX_AVATAR_SOURCE_BYTES: u64 = 64 * 1024;
const MAX_CALLS_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TREE_FILES: usize = 500;
const MAX_TREE_DEPTH: usize = 16;
const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);

const SKILL_IGNORED_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".hg",
    ".svn",
    "__pycache__",
    ".venv",
    "venv",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
];
const SKILL_IGNORED_FILES: &[&str] = &[".ds_store", "thumbs.db", "desktop.ini"];

// ---------------------------------------------------------------------------
// Link / symlink / atomic I/O primitives
// ---------------------------------------------------------------------------

pub(crate) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

pub(crate) fn is_regular_single_link_file(meta: &Metadata) -> bool {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return false;
        }
    }
    true
}

pub(crate) fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err(NEEDS_HOST);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(NEEDS_HOST),
    }
}

pub(crate) fn read_checked_file(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
    };
    if !is_regular_single_link_file(&meta) || meta.len() > max_bytes {
        return Err(NEEDS_HOST);
    }
    let file = File::open(path).map_err(|_| NEEDS_HOST)?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut buf).map_err(|_| NEEDS_HOST)?;
    if buf.len() as u64 > max_bytes {
        return Err(NEEDS_HOST);
    }
    Ok(Some(buf))
}

pub(crate) fn read_checked_json(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
    let Some(bytes) = read_checked_file(path, max_bytes)? else {
        return Ok(None);
    };
    let text = String::from_utf8(bytes).map_err(|_| NEEDS_HOST)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let val: Value = serde_json::from_str(trimmed).map_err(|_| NEEDS_HOST)?;
    Ok(Some(val))
}

fn check_writable_file(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) {
                return Err(REQUEST_FAILED);
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(crate) fn write_settings_json(profile: &Path, raw: &Value) -> Result<(), &'static str> {
    let mut text = serde_json::to_string(raw).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    let target = profile.join(SETTINGS_FILE_NAME);
    write_file_atomic(&target, text.as_bytes())
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let Some(parent) = target.parent() else {
        return Err(REQUEST_FAILED);
    };
    if parent.as_os_str().is_empty() {
        return Err(REQUEST_FAILED);
    }
    match fs::symlink_metadata(parent) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(REQUEST_FAILED);
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(parent).map_err(|_| REQUEST_FAILED)?;
        }
        Err(_) => return Err(REQUEST_FAILED),
    }

    check_writable_file(target)?;
    let mut legacy_os = target.as_os_str().to_os_string();
    legacy_os.push(".tmp");
    let legacy_tmp = PathBuf::from(legacy_os);
    check_writable_file(&legacy_tmp)?;
    if let Err(err) = fs::remove_file(&legacy_tmp)
        && err.kind() != io::ErrorKind::NotFound
    {
        return Err(REQUEST_FAILED);
    }

    let (tmp_path, mut file) = open_unique_temp_file(target)?;
    let write_res = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|_| REQUEST_FAILED);
    drop(file);

    let rename_res = write_res.and_then(|()| rename_with_retries(&tmp_path, target));
    if rename_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    rename_res
}

fn open_unique_temp_file(target: &Path) -> Result<(PathBuf, File), &'static str> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let start = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = target.with_file_name(format!(
        ".kettu-market-{}-{start:x}-{id:x}.tmp",
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
        .open(&tmp)
        .map(|file| (tmp, file))
        .map_err(|_| REQUEST_FAILED)
}

fn is_transient_rename_error(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        if matches!(
            err.raw_os_error(),
            Some(5 | 16 | 32 | 33 | 108 | 170 | 1314 | 1920)
        ) {
            return true;
        }
    }
    matches!(
        err.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy
    )
}

fn rename_with_retries(from: &Path, to: &Path) -> Result<(), &'static str> {
    for attempt in 0..=RENAME_RETRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                if !is_transient_rename_error(&err) || attempt >= RENAME_RETRIES {
                    return Err(REQUEST_FAILED);
                }
                #[cfg(windows)]
                if fs::symlink_metadata(to).is_ok_and(|meta| meta.is_dir()) {
                    return Err(REQUEST_FAILED);
                }
                thread::sleep(RENAME_RETRY_BASE.saturating_mul(attempt + 1));
            }
        }
    }
    Err(REQUEST_FAILED)
}

// ---------------------------------------------------------------------------
// Settings snapshot loading & parsing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) enum SkillAgents {
    All,
    List(Vec<String>),
}

#[derive(Clone, Debug)]
pub(crate) struct StoredSkill {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) display_name: Option<String>,
    pub(crate) description: String,
    pub(crate) source: String,
    pub(crate) origin: String,
    pub(crate) version: Option<String>,
    pub(crate) agents: SkillAgents,
    pub(crate) on: bool,
    pub(crate) copy: Option<String>,
}

impl StoredSkill {
    pub(crate) fn is_plugin(&self) -> bool {
        self.source == "plugin" || self.id.starts_with("plugin:")
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AgentOption {
    pub(crate) id: String,
    pub(crate) harness: String,
    pub(crate) name: String,
    pub(crate) config_dir: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct McpSpecValue {
    pub(crate) name: String,
    pub(crate) input: bool,
    pub(crate) value: Option<String>,
    pub(crate) secret: bool,
    pub(crate) required: bool,
    pub(crate) description: Option<String>,
    pub(crate) prefix: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum McpServerSpec {
    Http {
        transport: String,
        url: String,
        headers: Vec<McpSpecValue>,
        oauth_flow: Option<String>,
    },
    Stdio {
        runtime: Option<String>,
        command: String,
        args: Vec<String>,
        env: Vec<McpSpecValue>,
    },
}

impl McpServerSpec {
    pub(crate) fn wire_transport(&self) -> &'static str {
        match self {
            Self::Http { transport, .. } => {
                if transport == "sse" {
                    "sse"
                } else {
                    "http"
                }
            }
            Self::Stdio { runtime, .. } => {
                if runtime.as_deref() == Some("node") {
                    "node-stdio"
                } else {
                    "stdio"
                }
            }
        }
    }

    pub(crate) fn has_oauth(&self) -> bool {
        matches!(
            self,
            Self::Http {
                oauth_flow: Some(_),
                ..
            }
        )
    }

    pub(crate) fn inputs(&self) -> Vec<&McpSpecValue> {
        let slice = match self {
            Self::Http { headers, .. } => headers.as_slice(),
            Self::Stdio { env, .. } => env.as_slice(),
        };
        slice.iter().filter(|v| v.input).collect()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct McpServerRun {
    pub(crate) mode: String,
    pub(crate) idle_minutes: u64,
    pub(crate) start_seconds: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct StoredMcpServer {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) title: String,
    pub(crate) source: String,
    pub(crate) version: Option<String>,
    pub(crate) spec: McpServerSpec,
    pub(crate) agents: SkillAgents,
    pub(crate) on: bool,
    pub(crate) run: McpServerRun,
    pub(crate) tools_off: Vec<String>,
    pub(crate) projects_mode: String,
    pub(crate) terminal: bool,
    pub(crate) imported_from: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct MarketSettings {
    pub(crate) raw_obj: Map<String, Value>,
    pub(crate) cloud_enabled: bool,
    pub(crate) hosting_enabled: bool,
    pub(crate) locale: String,
    pub(crate) skills: Vec<StoredSkill>,
    pub(crate) disabled_builtin_skills: Vec<String>,
    pub(crate) disabled_builtin_groups: Vec<String>,
    pub(crate) disabled_builtin_tools: Vec<String>,
    pub(crate) kettu_off_agents: Vec<String>,
    pub(crate) external_mcp_enabled: bool,
    pub(crate) workflows_enabled: bool,
    pub(crate) workflow_suggest: bool,
    pub(crate) computer_use_enabled: bool,
    pub(crate) memory_enabled: bool,
    pub(crate) mcp_server_ids: HashMap<String, String>, // id -> source
    pub(crate) mcp_servers: Vec<StoredMcpServer>,
    pub(crate) agents: Vec<AgentOption>,
}

/// Loads effective raw settings JSON: prefers on-disk `<profile>/settings.json`
/// when present so sequential edits never observe stale caller snapshots, and
/// falls back to the caller's `raw` value when no file exists yet on disk.
pub(crate) fn load_effective_settings(
    profile: &Path,
    caller_raw: &Value,
) -> Result<MarketSettings, &'static str> {
    let profile_exists = validate_profile_dir(profile)?;
    let raw_val = if profile_exists {
        let disk_path = profile.join(SETTINGS_FILE_NAME);
        match read_checked_json(&disk_path, MAX_SETTINGS_BYTES)? {
            Some(disk) => disk,
            None => caller_raw.clone(),
        }
    } else {
        caller_raw.clone()
    };

    let obj = raw_val.as_object().ok_or(NEEDS_HOST)?;
    if !obj.is_empty() && obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }

    let hosting_enabled = obj
        .get("hosting")
        .and_then(|h| h.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // Defaults mirror `src/shared/settings.ts`: cloud.enabled defaults true,
    // cloud.marketplaceCatalog defaults false. Effective catalog access is
    // `cloud.enabled || cloud.marketplaceCatalog`.
    let cloud_obj = obj.get("cloud").and_then(Value::as_object);
    let cloud_on = cloud_obj
        .and_then(|c| c.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let catalog_on = cloud_obj
        .and_then(|c| c.get("marketplaceCatalog"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cloud_enabled = cloud_on || catalog_on;

    let locale = obj
        .get("general")
        .and_then(|g| g.get("language"))
        .and_then(Value::as_str)
        .filter(|s| *s == "en" || *s == "zh-CN")
        .unwrap_or("en")
        .to_owned();

    let mut skills = Vec::new();
    let mut disabled_builtin_skills = Vec::new();
    let mut mcp_server_ids = HashMap::new();
    let mut mcp_servers = Vec::new();

    if let Some(mp) = obj.get("marketplace").and_then(Value::as_object) {
        if let Some(arr) = mp.get("skills").and_then(Value::as_array) {
            for item in arr {
                if let Some(parsed) = parse_stored_skill(item) {
                    skills.push(parsed);
                }
            }
        }
        if let Some(arr) = mp.get("disabledBuiltinSkills").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for item in arr {
                if let Some(s) = item.as_str()
                    && is_valid_skill_name(s)
                    && seen.insert(s.to_owned())
                {
                    disabled_builtin_skills.push(s.to_owned());
                }
            }
        }
        if let Some(arr) = mp.get("mcp").and_then(Value::as_array) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(Value::as_str)
                    && !id.is_empty()
                {
                    let source = item
                        .get("source")
                        .and_then(Value::as_str)
                        .unwrap_or("manual")
                        .to_owned();
                    mcp_server_ids.insert(id.to_owned(), source);
                }
                if let Some(parsed) = parse_stored_mcp_server(item) {
                    mcp_servers.push(parsed);
                }
            }
        }
    }

    let kettu_obj = obj
        .get("mcp")
        .and_then(|m| m.get("kettu"))
        .and_then(Value::as_object);

    let mut disabled_builtin_groups = Vec::new();
    if let Some(groups) = kettu_obj
        .and_then(|k| k.get("disabledGroups"))
        .and_then(Value::as_array)
    {
        let mut seen = HashSet::new();
        for item in groups {
            if let Some(g) = item.as_str()
                && is_kettu_builtin_group(g)
                && seen.insert(g.to_owned())
            {
                disabled_builtin_groups.push(g.to_owned());
            }
        }
    }

    let mut disabled_builtin_tools = Vec::new();
    if let Some(tools) = kettu_obj
        .and_then(|k| k.get("disabledTools"))
        .and_then(Value::as_array)
    {
        let mut seen = HashSet::new();
        for item in tools {
            if let Some(name) = item.as_str().and_then(|s| safe_token_label(s, 80))
                && seen.insert(name.clone())
            {
                disabled_builtin_tools.push(name);
            }
        }
    }

    let mut kettu_off_agents = Vec::new();
    if let Some(off) = kettu_obj
        .and_then(|k| k.get("off"))
        .and_then(Value::as_array)
    {
        let mut seen = HashSet::new();
        for item in off {
            if let Some(id) = item.as_str()
                && is_real_agent(id)
                && seen.insert(id.to_owned())
            {
                kettu_off_agents.push(id.to_owned());
            }
        }
    }

    let external_mcp_enabled = kettu_obj
        .and_then(|k| k.get("external"))
        .and_then(|e| e.get("enabled"))
        .and_then(Value::as_bool)
        .or_else(|| {
            obj.get("desktopPreferences")
                .and_then(|d| d.get("builtin"))
                .and_then(|b| b.get("external"))
                .and_then(|e| e.get("enabled"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);

    let workflows_enabled = obj
        .get("workflow")
        .and_then(|w| w.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let workflow_suggest = obj
        .get("workflow")
        .and_then(|w| w.get("suggest"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let computer_use_enabled = obj
        .get("computerUse")
        .and_then(|c| c.get("enabled"))
        .and_then(Value::as_bool)
        .or_else(|| {
            obj.get("desktopPreferences")
                .and_then(|d| d.get("computerUse"))
                .and_then(|c| c.get("enabled"))
                .and_then(Value::as_bool)
        })
        .unwrap_or(false);
    let memory_enabled = obj
        .get("memory")
        .and_then(|m| m.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let agents = parse_agent_options(obj);

    Ok(MarketSettings {
        raw_obj: obj.clone(),
        cloud_enabled,
        hosting_enabled,
        locale,
        skills,
        disabled_builtin_skills,
        disabled_builtin_groups,
        disabled_builtin_tools,
        kettu_off_agents,
        external_mcp_enabled,
        workflows_enabled,
        workflow_suggest,
        computer_use_enabled,
        memory_enabled,
        mcp_server_ids,
        mcp_servers,
        agents,
    })
}

fn parse_stored_mcp_server(val: &Value) -> Option<StoredMcpServer> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    let name = obj.get("name").and_then(Value::as_str).unwrap_or(id);
    let title = obj.get("title").and_then(Value::as_str).unwrap_or(name);
    let source = obj
        .get("source")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "registry" | "manual" | "kettu" | "plugin"))
        .unwrap_or("manual");
    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let spec = parse_stored_mcp_spec(obj.get("spec")?)?;
    let agents = match obj.get("agents") {
        Some(Value::String(s)) if s == "all" => SkillAgents::All,
        Some(Value::Array(arr)) => {
            let mut list = Vec::new();
            for entry in arr {
                if let Some(s) = entry.as_str()
                    && is_real_agent(s)
                    && !list.iter().any(|x| x == s)
                {
                    list.push(s.to_owned());
                }
            }
            SkillAgents::List(list)
        }
        _ => SkillAgents::All,
    };
    let on = obj.get("on").and_then(Value::as_bool).unwrap_or(true);
    let def_run = default_mcp_run(&spec);
    let run = if let Some(r) = obj.get("run").and_then(Value::as_object) {
        McpServerRun {
            mode: r
                .get("mode")
                .and_then(Value::as_str)
                .filter(|m| matches!(*m, "session" | "folder" | "all" | "agent"))
                .unwrap_or(&def_run.mode)
                .to_owned(),
            idle_minutes: r
                .get("idleMinutes")
                .and_then(Value::as_u64)
                .unwrap_or(def_run.idle_minutes),
            start_seconds: r
                .get("startSeconds")
                .and_then(Value::as_u64)
                .unwrap_or(def_run.start_seconds),
        }
    } else {
        def_run
    };
    let tools_off: Vec<String> = obj
        .get("toolsOff")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let projects_mode = obj
        .get("projects")
        .and_then(|p| p.get("mode"))
        .and_then(Value::as_str)
        .filter(|m| matches!(*m, "only" | "except"))
        .unwrap_or("all")
        .to_owned();
    let terminal = obj.get("terminal").and_then(Value::as_bool).unwrap_or(true);
    let imported_from = obj.get("importedFrom").is_some_and(|v| !v.is_null());

    Some(StoredMcpServer {
        id: id.to_owned(),
        name: name.to_owned(),
        title: title.to_owned(),
        source: source.to_owned(),
        version,
        spec,
        agents,
        on,
        run,
        tools_off,
        projects_mode,
        terminal,
        imported_from,
    })
}

fn parse_stored_mcp_spec(val: &Value) -> Option<McpServerSpec> {
    let obj = val.as_object()?;
    match obj.get("type")?.as_str()? {
        "http" => {
            let url = obj.get("url")?.as_str()?.to_owned();
            let transport = obj
                .get("transport")
                .and_then(Value::as_str)
                .unwrap_or("streamable-http")
                .to_owned();
            let headers = obj
                .get("headers")
                .and_then(Value::as_array)
                .map(|arr| parse_stored_spec_values(arr))
                .unwrap_or_default();
            let oauth_flow = obj
                .get("oauth")
                .and_then(Value::as_object)
                .and_then(|o| o.get("flow"))
                .and_then(Value::as_str)
                .filter(|f| *f == "browser" || *f == "device")
                .map(ToOwned::to_owned);
            Some(McpServerSpec::Http {
                transport,
                url,
                headers,
                oauth_flow,
            })
        }
        "stdio" => {
            let command = obj.get("command")?.as_str()?.to_owned();
            let args: Vec<String> = obj
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToOwned::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let env = obj
                .get("env")
                .and_then(Value::as_array)
                .map(|arr| parse_stored_spec_values(arr))
                .unwrap_or_default();
            let runtime = obj
                .get("runtime")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(McpServerSpec::Stdio {
                runtime,
                command,
                args,
                env,
            })
        }
        _ => None,
    }
}

fn parse_stored_spec_values(arr: &[Value]) -> Vec<McpSpecValue> {
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let is_input = obj.get("input").and_then(Value::as_bool) == Some(true);
        out.push(McpSpecValue {
            name: name.to_owned(),
            input: is_input,
            value: obj
                .get("value")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            secret: obj.get("secret").and_then(Value::as_bool) == Some(true),
            required: obj.get("required").and_then(Value::as_bool) == Some(true),
            description: obj
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            prefix: obj
                .get("prefix")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        });
    }
    out
}

pub(super) fn parse_stored_skill(val: &Value) -> Option<StoredSkill> {
    let obj = val.as_object()?;
    let id = obj.get("id")?.as_str()?;
    let name = obj.get("name")?.as_str()?;
    let description = obj.get("description")?.as_str()?;
    let source = obj.get("source")?.as_str()?;
    let origin = obj.get("origin")?.as_str()?;
    let on = obj.get("on")?.as_bool()?;
    if id.is_empty() || !is_valid_skill_name(name) {
        return None;
    }
    if !matches!(source, "catalog" | "github" | "local" | "kettu" | "plugin") {
        return None;
    }
    let version = match obj.get("version") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        _ => return None,
    };
    let agents = match obj.get("agents")? {
        Value::String(s) if s == "all" => SkillAgents::All,
        Value::Array(arr) => {
            let mut list = Vec::new();
            for entry in arr {
                let s = entry.as_str()?;
                if is_real_agent(s) && !list.iter().any(|x| x == s) {
                    list.push(s.to_owned());
                }
            }
            SkillAgents::List(list)
        }
        _ => return None,
    };
    let display_name = obj
        .get("displayName")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && !has_forbidden_chars(s))
        .map(ToOwned::to_owned);
    let copy = obj
        .get("copy")
        .and_then(Value::as_str)
        .filter(|s| is_valid_skill_copy(s))
        .map(ToOwned::to_owned);
    Some(StoredSkill {
        id: id.to_owned(),
        name: name.to_owned(),
        display_name,
        description: description.to_owned(),
        source: source.to_owned(),
        origin: origin.to_owned(),
        version,
        agents,
        on,
        copy,
    })
}

fn parse_agent_options(obj: &Map<String, Value>) -> Vec<AgentOption> {
    let mut disabled = HashSet::new();
    if let Some(arr) = obj.get("disabledAgents").and_then(Value::as_array) {
        for item in arr {
            if let Some(id) = item.as_str() {
                disabled.insert(id.to_owned());
            }
        }
    }
    let mut by_id: HashMap<String, AgentOption> = HashMap::new();
    if let Some(agents) = obj.get("agents").and_then(Value::as_object) {
        for (id, entry) in agents {
            if !is_real_agent(id) || disabled.contains(id) {
                continue;
            }
            let hidden = entry
                .get("hidden")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let uninstalled = entry
                .get("uninstalled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if hidden || uninstalled {
                continue;
            }
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .map(|s| sanitize_skill_text(s, 240))
                .filter(|s| !s.is_empty())
                .or_else(|| find_harness(id).map(|h| h.name.to_owned()))
                .unwrap_or_else(|| format_harness_label(id));
            let config_dir = entry
                .get("configDir")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            by_id.insert(
                id.clone(),
                AgentOption {
                    id: id.clone(),
                    harness: harness_of(id).to_owned(),
                    name,
                    config_dir,
                },
            );
        }
    }
    if let Some(added) = obj.get("addedAgents").and_then(Value::as_array) {
        for entry in added {
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                continue;
            };
            if !is_real_agent(id) || disabled.contains(id) {
                continue;
            }
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .map(|s| sanitize_skill_text(s, 240))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format_harness_label(id));
            let config_dir = entry
                .get("configDir")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            by_id.insert(
                id.to_owned(),
                AgentOption {
                    id: id.to_owned(),
                    harness: harness_of(id).to_owned(),
                    name,
                    config_dir,
                },
            );
        }
    }
    let mut list: Vec<AgentOption> = by_id.into_values().collect();
    list.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    list
}

/// Prepares a mutable raw `settings.json` object for safe persistence, refusing
/// writes when `hosting.enabled == true` or profile directory is unsafe.
pub(crate) fn prepare_settings_for_write(
    profile: &Path,
    settings: &MarketSettings,
) -> Result<Map<String, Value>, &'static str> {
    let _ = validate_profile_dir(profile)?;
    if settings.hosting_enabled {
        return Err(NEEDS_HOST);
    }
    let mut next = settings.raw_obj.clone();
    next.insert("version".to_owned(), Value::from(1));
    Ok(next)
}

// ---------------------------------------------------------------------------
// Persisted state files
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct CachedCatalogSkill {
    pub(crate) id: String,
    pub(crate) repository: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) license: Option<String>,
    pub(crate) allowed_tools: Vec<String>,
    pub(crate) commit: Option<String>,
    pub(crate) dir: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct CachedSkillRepositoryCopy {
    pub(crate) fetched_at: Option<i64>,
    pub(crate) skills: Vec<CachedCatalogSkill>,
}

/// Reads `<profile>/state/market-skills.json` (version 2) per repository.
/// Returns `Ok(None)` when absent, and `Err("needs_host")` on v1, corruption,
/// or symlink/reparse points.
pub(crate) fn load_skills_catalog_file(
    profile: &Path,
) -> Result<Option<HashMap<String, CachedSkillRepositoryCopy>>, &'static str> {
    let path = profile.join("state").join("market-skills.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(2) {
        return Err(NEEDS_HOST);
    }
    let repos = obj
        .get("repositories")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let mut out = HashMap::new();
    for (repo_id, raw_copy) in repos {
        if skill_repository_id(repo_id).is_none() {
            return Err(NEEDS_HOST);
        }
        let copy = raw_copy.as_object().ok_or(NEEDS_HOST)?;
        let fetched_at = match copy.get("fetchedAt") {
            None | Some(Value::Null) => None,
            other => Some(json_finite_i64(other).ok_or(NEEDS_HOST)?),
        };
        let commit = match copy.get("commit") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err(NEEDS_HOST),
        };
        let dir = match copy.get("dir") {
            None | Some(Value::Null) => None,
            Some(Value::String(s))
                if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
            {
                Some(s.clone())
            }
            _ => return Err(NEEDS_HOST),
        };
        let skills = copy
            .get("skills")
            .and_then(Value::as_array)
            .ok_or(NEEDS_HOST)?;
        let mut parsed_skills = Vec::new();
        for item in skills {
            let Some(item_obj) = item.as_object() else {
                continue;
            };
            let Some(name) = item_obj.get("name").and_then(Value::as_str) else {
                continue;
            };
            if !is_valid_skill_name(name) {
                continue;
            }
            let Some(description) = item_obj.get("description").and_then(Value::as_str) else {
                continue;
            };
            let Some(folder) = item_obj.get("path").and_then(Value::as_str) else {
                continue;
            };
            if folder.len() > MAX_FILE_PATH_CHARS || has_forbidden_chars(folder) {
                continue;
            }
            let license = match item_obj.get("license") {
                None | Some(Value::Null) => None,
                Some(Value::String(s))
                    if s.len() <= MAX_LICENSE_CHARS && !has_forbidden_chars(s) =>
                {
                    Some(s.clone())
                }
                _ => continue,
            };
            let Some(tools_arr) = item_obj.get("allowedTools").and_then(Value::as_array) else {
                continue;
            };
            if tools_arr.len() > MAX_TOOLS {
                continue;
            }
            let mut allowed_tools = Vec::with_capacity(tools_arr.len());
            let mut tools_ok = true;
            for t in tools_arr {
                let Some(s) = t.as_str() else {
                    tools_ok = false;
                    break;
                };
                if s.len() > MAX_TOOL_CHARS || has_forbidden_chars(s) {
                    tools_ok = false;
                    break;
                }
                allowed_tools.push(s.to_owned());
            }
            if !tools_ok {
                continue;
            }
            let id = format!("{repo_id}:{name}");
            parsed_skills.push(CachedCatalogSkill {
                id,
                repository: repo_id.clone(),
                name: name.to_owned(),
                description: description.to_owned(),
                license,
                allowed_tools,
                commit: commit.clone(),
                dir: dir.clone(),
            });
        }
        out.insert(
            repo_id.clone(),
            CachedSkillRepositoryCopy {
                fetched_at,
                skills: parsed_skills,
            },
        );
    }
    Ok(Some(out))
}

/// Reads `<profile>/state/market-skills.json` (version 2) indexed by skill ID.
pub(crate) fn load_skills_catalog_cache(
    profile: &Path,
) -> Result<HashMap<String, CachedCatalogSkill>, &'static str> {
    let Some(repos) = load_skills_catalog_file(profile)? else {
        return Ok(HashMap::new());
    };
    let mut out = HashMap::new();
    for copy in repos.into_values() {
        for skill in copy.skills {
            out.insert(skill.id.clone(), skill);
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
pub(crate) struct CachedMcpCatalogFile {
    pub(crate) fetched_at: Option<i64>,
    pub(crate) entries: Map<String, Value>,
    pub(crate) ids: Option<Vec<String>>,
}

/// Reads `<profile>/state/market-catalog.json` (version 1). Fails closed with
/// `Err("needs_host")` on corruption, wrong version, or symlink/reparse points.
pub(crate) fn load_mcp_catalog_file(
    profile: &Path,
) -> Result<Option<CachedMcpCatalogFile>, &'static str> {
    let path = profile.join("state").join("market-catalog.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let fetched_at = match obj.get("fetchedAt") {
        None | Some(Value::Null) => None,
        other => Some(json_finite_i64(other).ok_or(NEEDS_HOST)?),
    };
    let entries = obj
        .get("entries")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?
        .clone();
    let ids = match obj.get("ids") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or(NEEDS_HOST)?;
                list.push(s.to_owned());
            }
            Some(list)
        }
        _ => return Err(NEEDS_HOST),
    };
    Ok(Some(CachedMcpCatalogFile {
        fetched_at,
        entries,
        ids,
    }))
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SkillUsageEntry {
    pub(crate) last_used_at: Option<i64>,
    pub(crate) first_seen_at: i64,
    pub(crate) disabled_at: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct SkillUsageData {
    pub(crate) tracked_since: Option<i64>,
    pub(crate) usage: HashMap<String, SkillUsageEntry>,
}

pub(crate) fn load_skill_usage(profile: &Path) -> Result<SkillUsageData, &'static str> {
    let path = profile.join("state").join("skill-usage.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(SkillUsageData::default());
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let tracked_since = json_finite_i64(obj.get("trackedSince")).ok_or(NEEDS_HOST)?;
    let usage_obj = obj
        .get("usage")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let mut usage = HashMap::new();
    for (id, raw) in usage_obj {
        if id.is_empty() {
            continue;
        }
        let Some(e) = raw.as_object() else {
            continue;
        };
        let Some(first_seen_at) = json_finite_i64(e.get("firstSeenAt")) else {
            continue;
        };
        let last_used_at = match e.get("lastUsedAt") {
            Some(Value::Null) => None,
            other => Some(match json_finite_i64(other) {
                Some(v) => v,
                None => continue,
            }),
        };
        let disabled_at = match e.get("disabledAt") {
            Some(Value::Null) => None,
            other => Some(match json_finite_i64(other) {
                Some(v) => v,
                None => continue,
            }),
        };
        usage.insert(
            id.clone(),
            SkillUsageEntry {
                last_used_at,
                first_seen_at,
                disabled_at,
            },
        );
    }
    Ok(SkillUsageData {
        tracked_since: Some(tracked_since),
        usage,
    })
}

#[derive(Clone, Debug)]
pub(crate) struct SkillRollbackEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) from_version: Option<String>,
    pub(crate) to_version: Option<String>,
    pub(crate) updated_at: i64,
    pub(crate) automatic: bool,
}

pub(crate) fn load_skill_rollbacks(
    profile: &Path,
) -> Result<Vec<SkillRollbackEntry>, &'static str> {
    let path = profile.join("state").join("market-skill-rollbacks.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(Vec::new());
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let entries = obj
        .get("entries")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let mut out = Vec::new();
    for (id, raw) in entries {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let Some(updated_at) = json_finite_i64(entry.get("updatedAt")) else {
            continue;
        };
        let Some(previous) = entry.get("previous").and_then(Value::as_object) else {
            continue;
        };
        let Some(prev_id) = previous.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(prev_name) = previous.get("name").and_then(Value::as_str) else {
            continue;
        };
        if prev_id != id || !is_valid_skill_name(prev_name) {
            continue;
        }
        let from_version = previous
            .get("version")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let to_version = entry
            .get("toVersion")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let automatic = entry
            .get("automatic")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        out.push(SkillRollbackEntry {
            id: id.clone(),
            name: prev_name.to_owned(),
            from_version,
            to_version,
            updated_at,
            automatic,
        });
    }
    Ok(out)
}

/// Checks `<profile>/state/skill-terminal.json` (version 1).
/// Returns `Ok(true)` if any agent has active terminal symlink sync (`on: true`),
/// `Ok(false)` if absent or all agents are `on: false`, and `Err("needs_host")`
/// on corruption, unsupported version, or symlink/reparse points.
pub(crate) fn has_active_skill_terminal_sync(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("state").join("skill-terminal.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let agents = obj
        .get("agents")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    for entry in agents.values() {
        if entry.get("on").and_then(Value::as_bool) == Some(true) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Checks `<profile>/state/mcp-terminal.json` (version 1) for any active MCP
/// terminal/app takeover (`on: true`). Fails closed on corruption/symlinks.
pub(crate) fn has_active_mcp_terminal_takeover(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("state").join("mcp-terminal.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let targets = obj
        .get("targets")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    for entry in targets.values() {
        if entry.get("on").and_then(Value::as_bool) == Some(true) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Returns `Ok(true)` if `<profile>/market-keys.json` exists (meaning encrypted
/// server inputs or OAuth tokens may be stored and only Node can clean them up).
pub(crate) fn market_keys_file_exists(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("market-keys.json");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(NEEDS_HOST);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(NEEDS_HOST),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct McpToolsServerEntry {
    pub(crate) accepted: HashMap<String, Value>,
    pub(crate) latest: HashMap<String, Value>,
}

/// Reads `<profile>/state/mcp-tools.json` (version 1). Fails closed with
/// `Err("needs_host")` on wrong version, corruption, or symlink/reparse points.
pub(crate) fn load_mcp_tools_state(
    profile: &Path,
) -> Result<HashMap<String, McpToolsServerEntry>, &'static str> {
    let path = profile.join("state").join("mcp-tools.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(HashMap::new());
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let servers = obj
        .get("servers")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let mut out = HashMap::new();
    for (id, raw) in servers.iter().take(500) {
        let Some(rec) = raw.as_object() else {
            continue;
        };
        let Some(acc_obj) = rec.get("accepted").and_then(Value::as_object) else {
            continue;
        };
        let Some(lat_obj) = rec.get("latest").and_then(Value::as_object) else {
            continue;
        };
        let mut accepted = HashMap::new();
        for (name, def) in acc_obj.iter().take(2_000) {
            if def.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                accepted.insert(name.clone(), def.clone());
            }
        }
        let mut latest = HashMap::new();
        for (name, def) in lat_obj.iter().take(2_000) {
            if def.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                latest.insert(name.clone(), def.clone());
            }
        }
        out.insert(id.clone(), McpToolsServerEntry { accepted, latest });
    }
    Ok(out)
}

/// Returns `Ok(true)` if `<profile>/state/mcp-tools.json` has an entry for `server_id`.
pub(crate) fn mcp_tools_has_server(profile: &Path, server_id: &str) -> Result<bool, &'static str> {
    Ok(load_mcp_tools_state(profile)?.contains_key(server_id))
}

/// Checks read-only whether `<profile>/ssh-servers.json` contains at least one
/// active non-deleted SSH server without reading any SSH secrets.
pub(crate) fn has_configured_ssh_servers(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("ssh-servers.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(false);
    };
    let Some(servers) = val.get("servers").and_then(Value::as_array) else {
        return Ok(false);
    };
    Ok(servers
        .iter()
        .any(|s| s.get("deletedAt").is_none_or(Value::is_null)))
}

/// Reads the most recently materialized on-disk built-in skill directory under
/// `<profile>/marketplace/kettu-skills/<set>/<skill_name>/SKILL.md` if present.
pub(crate) fn read_latest_kettu_skill_tree(
    profile: &Path,
    skill_name: &str,
) -> Result<Option<SkillTree>, &'static str> {
    let root = profile.join("marketplace").join("kettu-skills");
    let meta = match fs::symlink_metadata(&root) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(NEEDS_HOST);
    }
    let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry_res in fs::read_dir(&root).map_err(|_| NEEDS_HOST)? {
        let Ok(entry) = entry_res else {
            continue;
        };
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        if name.starts_with(".partial-") || name.starts_with('.') {
            continue;
        }
        let dir = entry.path();
        let Ok(m) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if is_symlink_or_reparse(&m) || !m.is_dir() {
            continue;
        }
        let skill_dir = dir.join(skill_name);
        if fs::symlink_metadata(&skill_dir)
            .is_ok_and(|sm| !is_symlink_or_reparse(&sm) && sm.is_dir())
        {
            let mtime = m.modified().unwrap_or(UNIX_EPOCH);
            candidates.push((mtime, skill_dir));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, skill_dir) in candidates {
        if let Some(tree) = read_skill_tree(&skill_dir)? {
            return Ok(Some(tree));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Skill directory tree reader
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct SkillFileEntry {
    pub(crate) path: String,
    pub(crate) size: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct SkillTree {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) skill_md: String,
    pub(crate) files: Vec<SkillFileEntry>,
    pub(crate) truncated: bool,
}

pub(crate) fn managed_skill_dir(profile: &Path, skill: &StoredSkill) -> PathBuf {
    profile
        .join("marketplace")
        .join("skills")
        .join(kept_folder(&skill.id, skill.copy.as_deref()))
        .join(&skill.name)
}

pub(crate) fn cached_catalog_skill_dir(
    profile: &Path,
    owner: &str,
    repo: &str,
    dir: &str,
    skill_name: &str,
) -> PathBuf {
    profile
        .join("marketplace")
        .join("catalog")
        .join(format!("{owner}-{repo}"))
        .join(dir)
        .join(skill_name)
}

/// Returns `Ok(true)` if a `<dir>.files.json` pending download marker exists
/// alongside a cached catalog skill folder (requiring Node to fetch remaining files).
pub(crate) fn has_pending_catalog_download(skill_dir: &Path) -> Result<bool, &'static str> {
    let mut os = skill_dir.as_os_str().to_os_string();
    os.push(".files.json");
    let marker = PathBuf::from(os);
    match fs::symlink_metadata(&marker) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(NEEDS_HOST),
    }
}

/// Reads `<dir>/SKILL.md` and enumerates regular files inside `dir`, matching
/// `src/agent-host/marketplace/skills.ts::readSkillTree` while rejecting symlinks
/// and enforcing `SKILL_MD_BYTES` and `MAX_TREE_FILES`.
pub(crate) fn read_skill_tree(dir: &Path) -> Result<Option<SkillTree>, &'static str> {
    let root_meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(NEEDS_HOST),
    };
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return Err(NEEDS_HOST);
    }

    let skill_md_path = dir.join("SKILL.md");
    let Some(md_bytes) = read_checked_file(&skill_md_path, MAX_SKILL_MD_BYTES as u64)? else {
        return Ok(None);
    };
    let skill_md = String::from_utf8(md_bytes).map_err(|_| NEEDS_HOST)?;

    let mut files = Vec::new();
    let mut truncated = false;
    walk_skill_dir(dir, "", 0, &mut files, &mut truncated)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));

    let fm = super::text::frontmatter_scalars(&skill_md);
    let fallback_name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("skill")
        .to_owned();
    let name = fm
        .get("name")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(&fallback_name)
        .to_owned();
    let description = fm
        .get("description")
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();

    Ok(Some(SkillTree {
        name,
        description,
        skill_md,
        files,
        truncated,
    }))
}

fn walk_skill_dir(
    dir: &Path,
    prefix: &str,
    depth: usize,
    files: &mut Vec<SkillFileEntry>,
    truncated: &mut bool,
) -> Result<(), &'static str> {
    if depth > MAX_TREE_DEPTH {
        *truncated = true;
        return Ok(());
    }
    let entries = fs::read_dir(dir).map_err(|_| NEEDS_HOST)?;
    for entry_res in entries {
        if files.len() >= MAX_TREE_FILES {
            *truncated = true;
            return Ok(());
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let os_name = entry.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        let full = entry.path();
        let Ok(meta) = fs::symlink_metadata(&full) else {
            continue;
        };
        let is_sym = is_symlink_or_reparse(&meta);
        let lower = name.to_ascii_lowercase();
        if SKILL_IGNORED_DIRS.contains(&lower.as_str()) && (meta.is_dir() || is_sym) {
            continue;
        }
        if SKILL_IGNORED_FILES.contains(&lower.as_str()) && meta.is_file() && !is_sym {
            continue;
        }
        if is_sym {
            continue;
        }
        let rel = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if meta.is_dir() {
            walk_skill_dir(&full, &rel, depth + 1, files, truncated)?;
        } else if meta.is_file() {
            files.push(SkillFileEntry {
                path: rel,
                size: meta.len(),
            });
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// MCP calls reader (`<profile>/state/mcp-calls/YYYY-MM-DD.jsonl`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct StoredMcpCall {
    pub(crate) at: u64,
    pub(crate) server_id: String,
    pub(crate) session_id: Option<String>,
    pub(crate) agent_id: Option<String>,
    pub(crate) tool: String,
    pub(crate) ms: u64,
    pub(crate) bytes: u64,
    pub(crate) result: String,
    pub(crate) error: Option<String>,
    pub(crate) folder: Option<String>,
    pub(crate) app: Option<String>,
}

const MCP_CALL_DAYS_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_MCP_CALL_LINE: usize = 8_192;

pub(crate) fn query_mcp_calls(
    profile: &Path,
    server_id: &str,
    failed_only: bool,
    since_ms: i64,
    query: &str,
    limit: usize,
    now_ms: i64,
) -> Result<Vec<StoredMcpCall>, &'static str> {
    let dir = profile.join("state").join("mcp-calls");
    let meta = match fs::symlink_metadata(&dir) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(NEEDS_HOST),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(NEEDS_HOST);
    }

    let kept_since = now_ms.saturating_sub(MCP_CALL_DAYS_MS);
    let effective_since = since_ms.max(kept_since).max(0);
    let min_day = utc_day_string(effective_since);
    let needle = query.trim().to_ascii_lowercase();

    let mut day_files: Vec<(String, PathBuf)> = Vec::new();
    for entry_res in fs::read_dir(&dir).map_err(|_| NEEDS_HOST)? {
        let entry = entry_res.map_err(|_| NEEDS_HOST)?;
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        let Some(day) = parse_call_log_day(name) else {
            continue;
        };
        if day >= min_day.as_str() {
            day_files.push((day.to_owned(), entry.path()));
        }
    }
    day_files.sort_by(|a, b| b.0.cmp(&a.0));

    let mut out = Vec::new();
    for (_, path) in day_files {
        let Some(bytes) = read_checked_file(&path, MAX_CALLS_FILE_BYTES)? else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut day_records = Vec::new();
        for line in text.split('\n') {
            let Some(rec) = parse_mcp_call_line(line) else {
                continue;
            };
            if rec.server_id != server_id {
                continue;
            }
            if i64::try_from(rec.at).unwrap_or(i64::MAX) < effective_since {
                continue;
            }
            if failed_only && rec.result == "ok" {
                continue;
            }
            if !needle.is_empty() && !rec.tool.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            day_records.push(rec);
        }
        day_records.reverse();
        out.extend(day_records);
        if out.len() >= limit {
            break;
        }
    }

    out.sort_by(|a, b| b.at.cmp(&a.at));
    out.truncate(limit);
    Ok(out)
}

fn parse_call_log_day(filename: &str) -> Option<&str> {
    let stem = filename.strip_suffix(".jsonl")?;
    let b = stem.as_bytes();
    if b.len() == 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        Some(stem)
    } else {
        None
    }
}

fn utc_day_string(epoch_ms: i64) -> String {
    let secs = epoch_ms.div_euclid(1_000);
    let dt =
        time::OffsetDateTime::from_unix_timestamp(secs).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!("{:04}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day())
}

fn parse_mcp_call_line(line: &str) -> Option<StoredMcpCall> {
    if line.is_empty() || line.len() > MAX_MCP_CALL_LINE {
        return None;
    }
    let raw: Value = serde_json::from_str(line).ok()?;
    let obj = raw.as_object()?;
    let at = json_finite_nonneg_u64(obj.get("at"))?;
    let server_id = obj.get("serverId")?.as_str()?.to_owned();
    let tool = obj.get("tool")?.as_str()?.to_owned();
    let session_id = match obj.get("sessionId")? {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        _ => return None,
    };
    let agent_id = match obj.get("agentId")? {
        Value::Null => None,
        Value::String(s) if is_agent_id(s) => Some(s.clone()),
        _ => return None,
    };
    let ms = json_finite_nonneg_u64(obj.get("ms"))?;
    let bytes = json_finite_nonneg_u64(obj.get("bytes"))?;
    let result = obj.get("result")?.as_str()?;
    if !matches!(
        result,
        "ok" | "tool-error" | "error" | "refused" | "cancelled"
    ) {
        return None;
    }
    let error = obj
        .get("error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let folder = if session_id.is_none() {
        obj.get("folder")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    } else {
        None
    };
    let app = if session_id.is_none() {
        obj.get("app")
            .and_then(Value::as_str)
            .filter(|a| mcp_terminal_app_label(a).is_some())
            .map(ToOwned::to_owned)
    } else {
        None
    };
    Some(StoredMcpCall {
        at,
        server_id,
        session_id,
        agent_id,
        tool,
        ms,
        bytes,
        result: result.to_owned(),
        error,
        folder,
        app,
    })
}

pub(crate) fn mcp_terminal_app_label(app: &str) -> Option<&'static str> {
    match app {
        "claude-desktop" => Some("Claude Desktop"),
        "cursor" => Some("Cursor"),
        "windsurf" => Some("Windsurf"),
        "vscode" => Some("VS Code"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Avatar packs reader (`<profile>/avatar-packs/<id>/`)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct InstalledAvatarSummary {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) installed_at: i64,
}

/// Lists installed Bot avatar packs from `<profile>/avatar-packs/<id>/` strictly
/// read-only. Fails closed with `Err("needs_host")` if any staging/recovery folder
/// or symlink/reparse point is present.
pub(crate) fn load_avatar_packs(
    profile: &Path,
    locale: &str,
) -> Result<Vec<InstalledAvatarSummary>, &'static str> {
    let root = profile.join("avatar-packs");
    let meta = match fs::symlink_metadata(&root) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(NEEDS_HOST),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(NEEDS_HOST);
    }

    let mut packs = Vec::new();
    for entry_res in fs::read_dir(&root).map_err(|_| NEEDS_HOST)? {
        let entry = entry_res.map_err(|_| NEEDS_HOST)?;
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        // Pending atomic replacement / staging requires Node's `recoverFolders`.
        if name.starts_with(".staging-")
            || name.contains(".old-")
            || name.contains(".new-")
            || name.contains(".tmp-")
        {
            return Err(NEEDS_HOST);
        }
        if !is_valid_avatar_pack_id(name) {
            continue;
        }
        let dir = entry.path();
        let dir_meta = fs::symlink_metadata(&dir).map_err(|_| NEEDS_HOST)?;
        if is_symlink_or_reparse(&dir_meta) {
            return Err(NEEDS_HOST);
        }
        if !dir_meta.is_dir() {
            continue;
        }
        let manifest_path = dir.join("avatars.json");
        let Some(manifest_val) = read_checked_json(&manifest_path, MAX_AVATAR_MANIFEST_BYTES)?
        else {
            continue;
        };
        let Some(manifest) = manifest_val.as_object() else {
            continue;
        };
        if manifest.get("format").and_then(Value::as_i64) != Some(1) {
            continue;
        }
        let Some(id) = manifest.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id != name || !is_valid_avatar_pack_id(id) {
            continue;
        }
        let Some(raw_name) = manifest.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(version) = manifest.get("version").and_then(Value::as_str) else {
            continue;
        };
        let resolved_name = resolve_localized_pack_name(manifest, raw_name, locale);
        let clean_name = sanitize_plain_text(&resolved_name, 80);
        let final_name = if clean_name.is_empty() {
            id.to_owned()
        } else {
            clean_name
        };
        let clean_version = sanitize_plain_text(version, 64);

        let installed_at =
            read_checked_json(&dir.join(".kettu-source.json"), MAX_AVATAR_SOURCE_BYTES)
                .ok()
                .flatten()
                .and_then(|v| json_finite_i64(v.get("installedAt")))
                .unwrap_or(0);

        packs.push(InstalledAvatarSummary {
            id: id.to_owned(),
            name: final_name,
            version: clean_version,
            installed_at,
        });
    }

    packs.sort_by(|a, b| {
        b.installed_at
            .cmp(&a.installed_at)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    packs.truncate(64);
    Ok(packs)
}

fn resolve_localized_pack_name(
    manifest: &Map<String, Value>,
    fallback: &str,
    locale: &str,
) -> String {
    let Some(locales) = manifest.get("locales").and_then(Value::as_object) else {
        return fallback.to_owned();
    };
    let short = locale.split('-').next().unwrap_or(locale);
    for key in [locale, short, "en"] {
        if let Some(name) = locales
            .get(key)
            .and_then(|entry| entry.get("name"))
            .and_then(Value::as_str)
            && !name.trim().is_empty()
        {
            return name.to_owned();
        }
    }
    fallback.to_owned()
}

pub(crate) fn json_finite_i64(value: Option<&Value>) -> Option<i64> {
    let v = value?;
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    if let Some(n) = v.as_u64() {
        return i64::try_from(n).ok();
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= (i64::MIN as f64)
        && f <= (i64::MAX as f64)
    {
        return Some(f as i64);
    }
    None
}

pub(crate) fn json_finite_nonneg_u64(value: Option<&Value>) -> Option<u64> {
    let v = value?;
    if let Some(n) = v.as_u64() {
        return Some(n);
    }
    if let Some(n) = v.as_i64() {
        return u64::try_from(n).ok();
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= 0.0
        && f <= (u64::MAX as f64)
    {
        return Some(f as u64);
    }
    None
}

pub(crate) fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
