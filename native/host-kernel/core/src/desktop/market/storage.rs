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

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::desktop::account::vault::{CredentialCipher, SystemCredentialCipher, zero_bytes};
use crate::desktop::agents::catalog::{find_harness, harness_of, is_agent_id};

use super::catalog::default_mcp_run;
use super::text::{
    MAX_FILE_PATH_CHARS, MAX_LICENSE_CHARS, MAX_SKILL_MD_BYTES, MAX_TOOL_CHARS, MAX_TOOLS,
    format_harness_label, has_forbidden_chars, home_short, is_kettu_builtin_group, is_real_agent,
    is_valid_avatar_pack_id, is_valid_skill_copy, is_valid_skill_name, kept_folder,
    safe_token_label, sanitize_plain_text, sanitize_skill_text, skill_repository_id,
};

pub(crate) const OPERATION_RESTRICTED: &str = "operation_restricted";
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
        return Err("invalid_path");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(crate) fn read_checked_file(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    if meta.len() > max_bytes {
        return Err(REQUEST_FAILED);
    }
    let file = File::open(path).map_err(|_| REQUEST_FAILED)?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut buf).map_err(|_| REQUEST_FAILED)?;
    if buf.len() as u64 > max_bytes {
        return Err(REQUEST_FAILED);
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
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let val: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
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
    let target = profile.join(SETTINGS_FILE_NAME);
    write_json_atomic(&target, raw)
}

pub(crate) fn write_json_atomic(target: &Path, raw: &Value) -> Result<(), &'static str> {
    let mut text = serde_json::to_string(raw).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    write_file_atomic(target, text.as_bytes())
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
    pub(crate) projects_paths: Vec<String>,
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

    let obj = raw_val.as_object().ok_or(REQUEST_FAILED)?;
    if !obj.is_empty() && obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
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
    let projects_paths: Vec<String> = obj
        .get("projects")
        .and_then(|p| p.get("paths"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();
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
        projects_paths,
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
        return Err(OPERATION_RESTRICTED);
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

/// Reads `<profile>/state/market-skills.json` (version 1 migrated in-memory, or version 2)
/// per repository. Returns `Ok(None)` when absent and domain errors on corruption/symlinks.
pub(crate) fn load_skills_catalog_file(
    profile: &Path,
) -> Result<Option<HashMap<String, CachedSkillRepositoryCopy>>, &'static str> {
    let path = profile.join("state").join("market-skills.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    let version = obj.get("version").and_then(Value::as_i64);

    if version == Some(1) {
        let dir = match obj.get("dir") {
            None | Some(Value::Null) => None,
            Some(Value::String(s))
                if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
            {
                Some(s.clone())
            }
            _ => return Err(REQUEST_FAILED),
        };
        let skills = obj
            .get("skills")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?;
        let repo_id = "anthropics/skills";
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
            parsed_skills.push(CachedCatalogSkill {
                id: format!("{repo_id}:{name}"),
                repository: repo_id.to_owned(),
                name: name.to_owned(),
                description: description.to_owned(),
                license: None,
                allowed_tools: Vec::new(),
                commit: None,
                dir: dir.clone(),
            });
        }
        let mut out = HashMap::new();
        out.insert(
            repo_id.to_owned(),
            CachedSkillRepositoryCopy {
                fetched_at: None,
                skills: parsed_skills,
            },
        );
        return Ok(Some(out));
    }

    if version != Some(2) {
        return Err(REQUEST_FAILED);
    }
    let repos = obj
        .get("repositories")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    let mut out = HashMap::new();
    for (repo_id, raw_copy) in repos {
        if skill_repository_id(repo_id).is_none() {
            return Err(REQUEST_FAILED);
        }
        let copy = raw_copy.as_object().ok_or(REQUEST_FAILED)?;
        let fetched_at = match copy.get("fetchedAt") {
            None | Some(Value::Null) => None,
            other => Some(json_finite_i64(other).ok_or(REQUEST_FAILED)?),
        };
        let commit = match copy.get("commit") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.clone()),
            _ => return Err(REQUEST_FAILED),
        };
        let dir = match copy.get("dir") {
            None | Some(Value::Null) => None,
            Some(Value::String(s))
                if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
            {
                Some(s.clone())
            }
            _ => return Err(REQUEST_FAILED),
        };
        let skills = copy
            .get("skills")
            .and_then(Value::as_array)
            .ok_or(REQUEST_FAILED)?;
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

/// Reads `<profile>/state/market-catalog.json` (version 1).
pub(crate) fn load_mcp_catalog_file(
    profile: &Path,
) -> Result<Option<CachedMcpCatalogFile>, &'static str> {
    let path = profile.join("state").join("market-catalog.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let fetched_at = match obj.get("fetchedAt") {
        None | Some(Value::Null) => None,
        other => Some(json_finite_i64(other).ok_or(REQUEST_FAILED)?),
    };
    let entries = obj
        .get("entries")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?
        .clone();
    let ids = match obj.get("ids") {
        None | Some(Value::Null) => None,
        Some(Value::Array(arr)) => {
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or(REQUEST_FAILED)?;
                list.push(s.to_owned());
            }
            Some(list)
        }
        _ => return Err(REQUEST_FAILED),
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
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let tracked_since = json_finite_i64(obj.get("trackedSince")).ok_or(REQUEST_FAILED)?;
    let usage_obj = obj
        .get("usage")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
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
    pub(crate) dir: Option<String>,
    pub(crate) previous_raw: Value,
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
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let entries = obj
        .get("entries")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    let mut out = Vec::new();
    for (id, raw) in entries {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let Some(updated_at) = json_finite_i64(entry.get("updatedAt")) else {
            continue;
        };
        let Some(previous_val) = entry.get("previous") else {
            continue;
        };
        let Some(previous) = previous_val.as_object() else {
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
        let dir = entry
            .get("dir")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && !s.contains('/')
                    && !s.contains('\\')
                    && *s != "."
                    && *s != ".."
                    && !has_forbidden_chars(s)
            })
            .map(ToOwned::to_owned);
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
            dir,
            previous_raw: previous_val.clone(),
            from_version,
            to_version,
            updated_at,
            automatic,
        });
    }
    Ok(out)
}

/// Checks `<profile>/state/skill-terminal.json` (version 1) for active terminal sync.
pub(crate) fn has_active_skill_terminal_sync(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("state").join("skill-terminal.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let agents = obj
        .get("agents")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    for entry in agents.values() {
        if entry.get("on").and_then(Value::as_bool) == Some(true) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Checks `<profile>/state/mcp-terminal.json` (version 1) for any active MCP
/// terminal/app takeover (`on: true`).
pub(crate) fn has_active_mcp_terminal_takeover(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("state").join("mcp-terminal.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let targets = obj
        .get("targets")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    for entry in targets.values() {
        if entry.get("on").and_then(Value::as_bool) == Some(true) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Returns `Ok(true)` if `<profile>/market-keys.json` exists.
pub(crate) fn market_keys_file_exists(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("market-keys.json");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct McpToolsServerEntry {
    pub(crate) accepted: HashMap<String, Value>,
    pub(crate) latest: HashMap<String, Value>,
}

/// Reads `<profile>/state/mcp-tools.json` (version 1).
pub(crate) fn load_mcp_tools_state(
    profile: &Path,
) -> Result<HashMap<String, McpToolsServerEntry>, &'static str> {
    let path = profile.join("state").join("mcp-tools.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(HashMap::new());
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let servers = obj
        .get("servers")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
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
        Err(_) => return Err(REQUEST_FAILED),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    let mut candidates: Vec<(SystemTime, PathBuf)> = Vec::new();
    for entry_res in fs::read_dir(&root).map_err(|_| REQUEST_FAILED)? {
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
        Err(_) => Err(REQUEST_FAILED),
    }
}

/// Reads `<dir>/SKILL.md` and enumerates regular files inside `dir`, matching
/// `src/agent-host/marketplace/skills.ts::readSkillTree` while rejecting symlinks
/// and enforcing `SKILL_MD_BYTES` and `MAX_TREE_FILES`.
pub(crate) fn read_skill_tree(dir: &Path) -> Result<Option<SkillTree>, &'static str> {
    let root_meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }

    let skill_md_path = dir.join("SKILL.md");
    let Some(md_bytes) = read_checked_file(&skill_md_path, MAX_SKILL_MD_BYTES as u64)? else {
        return Ok(None);
    };
    let skill_md = String::from_utf8(md_bytes).map_err(|_| REQUEST_FAILED)?;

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
    let entries = fs::read_dir(dir).map_err(|_| REQUEST_FAILED)?;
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
        Err(_) => return Err(REQUEST_FAILED),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }

    let kept_since = now_ms.saturating_sub(MCP_CALL_DAYS_MS);
    let effective_since = since_ms.max(kept_since).max(0);
    let min_day = utc_day_string(effective_since);
    let needle = query.trim().to_ascii_lowercase();

    let mut day_files: Vec<(String, PathBuf)> = Vec::new();
    for entry_res in fs::read_dir(&dir).map_err(|_| REQUEST_FAILED)? {
        let entry = entry_res.map_err(|_| REQUEST_FAILED)?;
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
/// read-only, skipping transient staging folders and rejecting symlinks.
pub(crate) fn load_avatar_packs(
    profile: &Path,
    locale: &str,
) -> Result<Vec<InstalledAvatarSummary>, &'static str> {
    let root = profile.join("avatar-packs");
    let meta = match fs::symlink_metadata(&root) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }

    let mut packs = Vec::new();
    for entry_res in fs::read_dir(&root).map_err(|_| REQUEST_FAILED)? {
        let entry = entry_res.map_err(|_| REQUEST_FAILED)?;
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        if name.starts_with(".staging-")
            || name.contains(".old-")
            || name.contains(".new-")
            || name.contains(".tmp-")
        {
            continue;
        }
        if !is_valid_avatar_pack_id(name) {
            continue;
        }
        let dir = entry.path();
        let dir_meta = fs::symlink_metadata(&dir).map_err(|_| REQUEST_FAILED)?;
        if is_symlink_or_reparse(&dir_meta) {
            return Err(OPERATION_RESTRICTED);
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

pub(crate) fn random_hex_handle(prefix: &str) -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
    let mut out = String::with_capacity(prefix.len() + 33);
    out.push_str(prefix);
    out.push('_');
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Local `market-keys.json` reader, updater, and pruner (via OS vault cipher)
// ---------------------------------------------------------------------------

const MAX_KEYS_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MARKET_KEYS_VERSION: i64 = 3;
// Token renewal runs outside the broker thread. Serialize all
// read-modify-write operations, including concurrent edits to unrelated keys.
static KEY_WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn mcp_header_input(
    profile: &Path,
    id: &str,
    name: &str,
) -> Result<Option<String>, &'static str> {
    let Some(keys) = open_market_keys_file(profile).map_err(|_| "mcp_credentials_required")? else {
        return Ok(None);
    };
    let value = keys
        .contents
        .get("values")
        .and_then(|values| values.get(id))
        .and_then(|server| server.get(name));
    match value {
        None => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text))
            if text.len() <= 16 * 1024 && !text.chars().any(char::is_control) =>
        {
            Ok(Some(text.clone()))
        }
        Some(_) => Err("mcp_credentials_required"),
    }
}

pub(super) fn read_grant(profile: &Path, id: &str) -> Result<Option<Value>, &'static str> {
    let Some(keys) = open_market_keys_file(profile)? else {
        return Ok(None);
    };
    keys.contents
        .get("oauth")
        .and_then(|o| o.get(id))
        .map(|state| {
            let text = state
                .as_str()
                .filter(|s| s.len() <= 64 * 1024)
                .ok_or(REQUEST_FAILED)?;
            serde_json::from_str(text).map_err(|_| REQUEST_FAILED)
        })
        .transpose()
}

pub(super) fn save_grant(
    profile: &Path,
    id: &str,
    grant: &Value,
    expected: Option<&Value>,
) -> Result<(), &'static str> {
    let _writer = KEY_WRITER.lock().map_err(|_| REQUEST_FAILED)?;
    if let Some(previous) = expected
        && read_grant(profile, id)?.as_ref() != Some(previous)
    {
        return Err("conflict");
    }
    let mut contents = open_market_keys_file(profile)?
        .map(|v| v.contents)
        .unwrap_or_else(|| {
            Map::from_iter([("values".into(), json!({})), ("agentEnv".into(), json!({}))])
        });
    let grants = contents
        .entry("oauth")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(REQUEST_FAILED)?;
    let text = serde_json::to_string(grant).map_err(|_| REQUEST_FAILED)?;
    if text.len() > 64 * 1024 {
        return Err(REQUEST_FAILED);
    }
    grants.insert(id.to_owned(), Value::String(text));
    save_market_keys_file(profile, &contents, true)
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MarketKeysSummary {
    pub(crate) keys_set: HashMap<String, Vec<String>>,
    pub(crate) oauth_servers: HashMap<String, String>,
}

struct OpenedMarketKeys {
    version: i64,
    encrypted: bool,
    contents: Map<String, Value>,
}

fn open_market_keys_file(profile: &Path) -> Result<Option<OpenedMarketKeys>, &'static str> {
    let path = profile.join("market-keys.json");
    let Some(val) = read_checked_json(&path, MAX_KEYS_FILE_BYTES)? else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    let version = obj
        .get("version")
        .and_then(Value::as_i64)
        .ok_or(REQUEST_FAILED)?;
    if !matches!(version, 1..=MARKET_KEYS_VERSION) {
        return Err(REQUEST_FAILED);
    }
    let encrypted = obj
        .get("encrypted")
        .and_then(Value::as_bool)
        .ok_or(REQUEST_FAILED)?;
    let raw_contents = obj.get("contents").ok_or(REQUEST_FAILED)?;

    let contents_val: Value = if encrypted {
        let encoded = raw_contents.as_str().ok_or(REQUEST_FAILED)?;
        let cipher = SystemCredentialCipher;
        if !cipher.available() {
            return Err(OPERATION_RESTRICTED);
        }
        let ciphertext = BASE64_STD
            .decode(encoded.as_bytes())
            .map_err(|_| REQUEST_FAILED)?;
        let mut plain = cipher.decrypt(&ciphertext)?;
        let parsed = serde_json::from_slice::<Value>(&plain).map_err(|_| REQUEST_FAILED);
        zero_bytes(&mut plain);
        parsed?
    } else {
        raw_contents.clone()
    };

    let contents = if version == 1 {
        let values = contents_val.as_object().ok_or(REQUEST_FAILED)?.clone();
        let mut wrapped = Map::new();
        wrapped.insert("values".to_owned(), Value::Object(values));
        wrapped.insert("oauth".to_owned(), json!({}));
        wrapped.insert("agentEnv".to_owned(), json!({}));
        wrapped
    } else {
        contents_val.as_object().ok_or(REQUEST_FAILED)?.clone()
    };

    Ok(Some(OpenedMarketKeys {
        version,
        encrypted,
        contents,
    }))
}

fn save_market_keys_file(
    profile: &Path,
    contents: &Map<String, Value>,
    prefer_encrypted: bool,
) -> Result<(), &'static str> {
    let cipher = SystemCredentialCipher;
    let use_encrypted = prefer_encrypted && cipher.available();
    let file_val = if use_encrypted {
        let mut plain = serde_json::to_vec(contents).map_err(|_| REQUEST_FAILED)?;
        let encrypted_res = cipher.encrypt(&plain);
        zero_bytes(&mut plain);
        let sealed = encrypted_res?;
        let encoded = BASE64_STD.encode(&sealed);
        json!({
            "version": MARKET_KEYS_VERSION,
            "encrypted": true,
            "contents": encoded,
        })
    } else if prefer_encrypted {
        return Err(OPERATION_RESTRICTED);
    } else {
        json!({
            "version": MARKET_KEYS_VERSION,
            "encrypted": false,
            "contents": Value::Object(contents.clone()),
        })
    };
    write_json_atomic(&profile.join("market-keys.json"), &file_val)
}

/// Reads non-secret key presence and OAuth connection presence from `<profile>/market-keys.json`.
/// Never returns any secret value.
pub(crate) fn load_market_keys_summary(profile: &Path) -> Result<MarketKeysSummary, &'static str> {
    let Some(opened) = open_market_keys_file(profile)? else {
        return Ok(MarketKeysSummary::default());
    };
    let _ = opened.version;
    let _ = opened.encrypted;
    let mut summary = MarketKeysSummary::default();
    if let Some(values) = opened.contents.get("values").and_then(Value::as_object) {
        for (server_id, inputs) in values {
            if let Some(map) = inputs.as_object() {
                let mut names: Vec<String> = map
                    .iter()
                    .filter(|(_, v)| v.as_str().is_some_and(|s| !s.is_empty()))
                    .map(|(k, _)| k.clone())
                    .collect();
                names.sort();
                if !names.is_empty() {
                    summary.keys_set.insert(server_id.clone(), names);
                }
            }
        }
    }
    if let Some(oauth) = opened.contents.get("oauth").and_then(Value::as_object) {
        for (server_id, state) in oauth {
            if let Some(state) = state.as_str().filter(|s| s.len() <= 64 * 1024)
                && let Ok(grant) = serde_json::from_str::<Value>(state)
                && let Some(url) = grant["url"].as_str()
                && super::oauth::validate_grant(&grant, url).is_ok()
            {
                summary
                    .oauth_servers
                    .insert(server_id.clone(), url.to_owned());
            }
        }
    }
    Ok(summary)
}

/// Updates input key values for a single installed MCP server in `<profile>/market-keys.json`.
pub(crate) fn update_market_keys_for_server(
    profile: &Path,
    server_id: &str,
    updates: &[(String, Option<String>)],
) -> Result<(), &'static str> {
    let _writer = KEY_WRITER.lock().map_err(|_| REQUEST_FAILED)?;
    let existing = open_market_keys_file(profile)?;
    let prefer_encrypted = existing
        .as_ref()
        .map(|o| o.encrypted)
        .unwrap_or_else(|| SystemCredentialCipher.available());
    let mut contents = existing.map(|o| o.contents).unwrap_or_else(|| {
        let mut m = Map::new();
        m.insert("values".to_owned(), json!({}));
        m.insert("oauth".to_owned(), json!({}));
        m.insert("agentEnv".to_owned(), json!({}));
        m
    });
    let values = contents
        .entry("values".to_owned())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or(REQUEST_FAILED)?;
    let mut server_map = values
        .get(server_id)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (name, val) in updates {
        match val {
            Some(v) => {
                server_map.insert(name.clone(), Value::String(v.clone()));
            }
            None => {
                server_map.remove(name);
            }
        }
    }
    if server_map.is_empty() {
        values.remove(server_id);
    } else {
        values.insert(server_id.to_owned(), Value::Object(server_map));
    }
    save_market_keys_file(profile, &contents, prefer_encrypted)
}

/// Removes all stored input keys and OAuth state for `server_id` when uninstalling.
pub(crate) fn remove_market_keys_for_server(
    profile: &Path,
    server_id: &str,
) -> Result<(), &'static str> {
    let _writer = KEY_WRITER.lock().map_err(|_| REQUEST_FAILED)?;
    let Some(mut opened) = open_market_keys_file(profile)? else {
        return Ok(());
    };
    let mut changed = false;
    if let Some(values) = opened
        .contents
        .get_mut("values")
        .and_then(Value::as_object_mut)
        && values.remove(server_id).is_some()
    {
        changed = true;
    }
    if let Some(oauth) = opened
        .contents
        .get_mut("oauth")
        .and_then(Value::as_object_mut)
        && oauth.remove(server_id).is_some()
    {
        changed = true;
    }
    if !changed {
        return Ok(());
    }
    save_market_keys_file(profile, &opened.contents, opened.encrypted)
}

/// Removes only the OAuth sign-in state for `server_id` in `<profile>/market-keys.json`.
pub(crate) fn clear_market_oauth_for_server(
    profile: &Path,
    server_id: &str,
) -> Result<(), &'static str> {
    clear_market_oauth(profile, server_id, None)
}

fn clear_market_oauth(
    profile: &Path,
    server_id: &str,
    expected: Option<&Value>,
) -> Result<(), &'static str> {
    let _writer = KEY_WRITER.lock().map_err(|_| REQUEST_FAILED)?;
    if let Some(value) = expected
        && read_grant(profile, server_id)?.as_ref() != Some(value)
    {
        return Err("conflict");
    }
    let Some(mut opened) = open_market_keys_file(profile)? else {
        return Ok(());
    };
    let changed = opened
        .contents
        .get_mut("oauth")
        .and_then(Value::as_object_mut)
        .is_some_and(|oauth| oauth.remove(server_id).is_some());
    if !changed {
        return Ok(());
    }
    save_market_keys_file(profile, &opened.contents, opened.encrypted)
}

pub(super) fn clear_market_oauth_if_current(
    profile: &Path,
    server_id: &str,
    expected: &Value,
) -> Result<(), &'static str> {
    clear_market_oauth(profile, server_id, Some(expected))
}

// ---------------------------------------------------------------------------
// Persisted `state/mcp-tools.json` mutation helpers
// ---------------------------------------------------------------------------

/// Promotes `names` from `latest` into `accepted` for `server_id` in `<profile>/state/mcp-tools.json`.
pub(crate) fn accept_mcp_tools_in_state(
    profile: &Path,
    server_id: &str,
    names: &[String],
) -> Result<(), &'static str> {
    let path = profile.join("state").join("mcp-tools.json");
    let Some(mut val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Err("conflict");
    };
    let obj = val.as_object_mut().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let servers = obj
        .get_mut("servers")
        .and_then(Value::as_object_mut)
        .ok_or(REQUEST_FAILED)?;
    let rec = servers
        .get_mut(server_id)
        .and_then(Value::as_object_mut)
        .ok_or("conflict")?;
    let latest_clone = rec
        .get("latest")
        .and_then(Value::as_object)
        .cloned()
        .ok_or("conflict")?;
    let accepted = rec
        .get_mut("accepted")
        .and_then(Value::as_object_mut)
        .ok_or("conflict")?;
    for name in names {
        let Some(def) = latest_clone.get(name) else {
            return Err("conflict");
        };
        accepted.insert(name.clone(), def.clone());
    }
    rec.insert("updatedAt".to_owned(), json!(current_epoch_ms()));
    write_json_atomic(&path, &val)
}

/// Removes `server_id` from `<profile>/state/mcp-tools.json` if present.
pub(crate) fn remove_mcp_tools_server(profile: &Path, server_id: &str) -> Result<(), &'static str> {
    let path = profile.join("state").join("mcp-tools.json");
    let Some(mut val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(());
    };
    let obj = val.as_object_mut().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let removed = obj
        .get_mut("servers")
        .and_then(Value::as_object_mut)
        .is_some_and(|servers| servers.remove(server_id).is_some());
    if !removed {
        return Ok(());
    }
    write_json_atomic(&path, &val)
}

// ---------------------------------------------------------------------------
// Persisted `state/skill-terminal.json` ledger & local owned symlink sync
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct SkillTerminalLedgerEntry {
    pub(crate) on: bool,
    pub(crate) dir: String,
    pub(crate) links: HashMap<String, String>,
    pub(crate) since: i64,
}

pub(crate) fn load_skill_terminal_ledger(
    profile: &Path,
) -> Result<HashMap<String, SkillTerminalLedgerEntry>, &'static str> {
    let path = profile.join("state").join("skill-terminal.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(HashMap::new());
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let agents = obj
        .get("agents")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    let mut out = HashMap::new();
    for (id, raw) in agents {
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let Some(on) = entry.get("on").and_then(Value::as_bool) else {
            continue;
        };
        let Some(dir) = entry.get("dir").and_then(Value::as_str) else {
            continue;
        };
        let mut links = HashMap::new();
        if let Some(lmap) = entry.get("links").and_then(Value::as_object) {
            for (name, target) in lmap {
                if let Some(t) = target.as_str()
                    && !name.is_empty()
                    && !name.contains('/')
                    && !name.contains('\\')
                {
                    links.insert(name.clone(), t.to_owned());
                }
            }
        }
        let since = json_finite_i64(entry.get("since")).unwrap_or(0);
        out.insert(
            id.clone(),
            SkillTerminalLedgerEntry {
                on,
                dir: dir.to_owned(),
                links,
                since,
            },
        );
    }
    Ok(out)
}

fn save_skill_terminal_ledger(
    profile: &Path,
    agents: &HashMap<String, SkillTerminalLedgerEntry>,
) -> Result<(), &'static str> {
    let mut map = Map::new();
    for (id, entry) in agents {
        let mut links_obj = Map::new();
        for (name, target) in &entry.links {
            links_obj.insert(name.clone(), Value::String(target.clone()));
        }
        map.insert(
            id.clone(),
            json!({
                "on": entry.on,
                "dir": entry.dir,
                "links": Value::Object(links_obj),
                "since": entry.since,
            }),
        );
    }
    write_json_atomic(
        &profile.join("state").join("skill-terminal.json"),
        &json!({ "version": 1, "agents": Value::Object(map) }),
    )
}

pub(crate) fn current_home_dir_opt() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

pub(crate) fn skill_terminal_dir_for_agent(
    agent_id: &str,
    home: &Path,
    config_dir: Option<&str>,
) -> Option<PathBuf> {
    match harness_of(agent_id) {
        "claude-code" => {
            let base = config_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".claude"));
            Some(base.join("skills"))
        }
        "codex" => Some(home.join(".agents").join("skills")),
        "opencode" => {
            let base = config_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config").join("opencode"));
            Some(base.join("skills"))
        }
        "pi" => {
            let base = config_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".pi").join("agent"));
            Some(base.join("skills"))
        }
        _ => None,
    }
}

fn is_owned_skill_link(link_path: &Path, expected_target: Option<&str>, store_root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(link_path) else {
        return false;
    };
    if !is_symlink_or_reparse(&meta) {
        return false;
    }
    let Ok(raw_target) = fs::read_link(link_path) else {
        return false;
    };
    let resolved = if raw_target.is_absolute() {
        raw_target
    } else {
        link_path
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .join(raw_target)
    };
    if let Some(expected) = expected_target
        && resolved == Path::new(expected)
    {
        return true;
    }
    if resolved.starts_with(store_root) {
        return true;
    }
    if let (Ok(real_link), Ok(real_store)) =
        (fs::canonicalize(link_path), fs::canonicalize(store_root))
        && real_link.starts_with(&real_store)
    {
        return true;
    }
    false
}

fn remove_link_entry(link_path: &Path) {
    #[cfg(windows)]
    {
        if fs::remove_dir(link_path).is_err() {
            let _ = fs::remove_file(link_path);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = fs::remove_file(link_path);
    }
}

fn create_dir_link(target: &Path, link_path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link_path)
    }
    #[cfg(windows)]
    {
        std::os::windows::fs::symlink_dir(target, link_path)
    }
}

fn skill_enabled_for_agent(skill: &StoredSkill, agent_id: &str) -> bool {
    skill.on
        && !skill.is_plugin()
        && match &skill.agents {
            SkillAgents::All => true,
            SkillAgents::List(list) => list.iter().any(|a| a == agent_id),
        }
}

/// Projects terminal skill sync rows read-only from `<profile>/state/skill-terminal.json`.
pub(crate) fn project_skill_terminal_rows(
    profile: &Path,
    settings: &MarketSettings,
) -> Result<Vec<Value>, &'static str> {
    let ledger = load_skill_terminal_ledger(profile)?;
    let Some(home) = current_home_dir_opt() else {
        return Ok(Vec::new());
    };
    let mut rows = Vec::new();
    for agent in &settings.agents {
        let Some(default_dir) =
            skill_terminal_dir_for_agent(&agent.id, &home, agent.config_dir.as_deref())
        else {
            continue;
        };
        let entry = ledger.get(&agent.id);
        let on = entry.is_some_and(|e| e.on);
        let dir_str = entry
            .map(|e| e.dir.as_str())
            .filter(|d| !d.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| default_dir.to_string_lossy().into_owned());
        rows.push(json!({
            "agentId": agent.id,
            "dirShort": home_short(&dir_str),
            "on": on,
            "syncedCount": if on { entry.map_or(0, |e| e.links.len()) } else { 0 },
            "conflicts": [],
            "error": Value::Null,
        }));
    }
    Ok(rows)
}

/// Reconciles managed terminal skill symlinks matching `src/agent-host/marketplace/skill-terminal.ts`.
/// Never overwrites or removes non-owned user directories/files.
pub(crate) fn reconcile_skill_terminal(
    profile: &Path,
    settings: &MarketSettings,
    toggle: Option<(&str, bool)>,
) -> Result<Vec<Value>, &'static str> {
    let Some(home) = current_home_dir_opt() else {
        return Err(REQUEST_FAILED);
    };
    let mut ledger = load_skill_terminal_ledger(profile)?;
    let mut errors: HashMap<String, String> = HashMap::new();
    let mut conflicts_by_agent: HashMap<String, Vec<String>> = HashMap::new();

    if let Some((agent_id, on)) = toggle {
        let cfg = settings
            .agents
            .iter()
            .find(|a| a.id == agent_id)
            .and_then(|a| a.config_dir.as_deref());
        let Some(dir) = skill_terminal_dir_for_agent(agent_id, &home, cfg) else {
            errors.insert(
                agent_id.to_owned(),
                "This agent does not use a local skills directory.".to_owned(),
            );
            return build_terminal_rows_with_state(
                settings,
                &home,
                &ledger,
                &conflicts_by_agent,
                &errors,
            );
        };
        let prev = ledger.get(agent_id).cloned();
        let since = if on {
            prev.as_ref()
                .filter(|p| p.on)
                .map(|p| p.since)
                .unwrap_or_else(current_epoch_ms)
        } else {
            prev.as_ref().map(|p| p.since).unwrap_or(0)
        };
        ledger.insert(
            agent_id.to_owned(),
            SkillTerminalLedgerEntry {
                on,
                dir: dir.to_string_lossy().into_owned(),
                links: prev.map(|p| p.links).unwrap_or_default(),
                since,
            },
        );
    }

    if ledger.is_empty() {
        return build_terminal_rows_with_state(
            settings,
            &home,
            &ledger,
            &conflicts_by_agent,
            &errors,
        );
    }

    let store_root = profile.join("marketplace").join("skills");
    let mut existing_dirs: HashMap<String, PathBuf> = HashMap::new();
    for skill in &settings.skills {
        if !skill.on || !is_valid_skill_name(&skill.name) {
            continue;
        }
        let dir = managed_skill_dir(profile, skill);
        if fs::symlink_metadata(&dir).is_ok_and(|m| !is_symlink_or_reparse(&m) && m.is_dir()) {
            existing_dirs.insert(skill.id.clone(), dir);
        }
    }

    let active_agents: HashMap<&str, Option<&str>> = settings
        .agents
        .iter()
        .map(|a| (a.id.as_str(), a.config_dir.as_deref()))
        .collect();

    let mut wanted_by_agent: HashMap<String, HashMap<String, String>> = HashMap::new();
    let mut wanted_by_dir: HashMap<PathBuf, HashMap<String, String>> = HashMap::new();

    for (agent_id, entry) in &mut ledger {
        let Some(cfg) = active_agents.get(agent_id.as_str()).copied() else {
            continue;
        };
        let Some(cur_dir) = skill_terminal_dir_for_agent(agent_id, &home, cfg) else {
            continue;
        };
        if !entry.on {
            continue;
        }
        entry.dir = cur_dir.to_string_lossy().into_owned();
        let mut wanted = HashMap::new();
        for skill in &settings.skills {
            if !skill_enabled_for_agent(skill, agent_id) {
                continue;
            }
            if let Some(target_dir) = existing_dirs.get(&skill.id) {
                wanted
                    .entry(skill.name.clone())
                    .or_insert_with(|| target_dir.to_string_lossy().into_owned());
            }
        }
        let dir_wanted = wanted_by_dir.entry(cur_dir).or_default();
        for (name, target) in &wanted {
            dir_wanted
                .entry(name.clone())
                .or_insert_with(|| target.clone());
        }
        wanted_by_agent.insert(agent_id.clone(), wanted);
    }

    // Step 1: remove stale owned links not wanted by any active agent sharing the same dir.
    for (agent_id, entry) in &mut ledger {
        let dir_path = PathBuf::from(&entry.dir);
        let shared = wanted_by_dir.get(&dir_path);
        let agent_wanted = wanted_by_agent.get(agent_id);
        let prev_links: Vec<(String, String)> = entry
            .links
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        for (name, old_target) in prev_links {
            if entry.on
                && agent_wanted.and_then(|w| w.get(&name)).map(String::as_str)
                    == Some(old_target.as_str())
            {
                continue;
            }
            if shared.is_none_or(|s| !s.contains_key(&name)) {
                let link_path = dir_path.join(&name);
                if is_owned_skill_link(&link_path, Some(&old_target), &store_root) {
                    remove_link_entry(&link_path);
                }
            }
            entry.links.remove(&name);
        }
    }

    // Step 2: create/update links for active agents, protecting non-owned entries.
    for (agent_id, wanted) in &wanted_by_agent {
        let Some(entry) = ledger.get_mut(agent_id) else {
            continue;
        };
        let dir_path = PathBuf::from(&entry.dir);
        let mut conflicts = Vec::new();
        let mut next_links = HashMap::new();
        if let Err(err) = fs::create_dir_all(&dir_path) {
            errors.insert(agent_id.clone(), sanitize_plain_text(&err.to_string(), 300));
            entry.links = next_links;
            continue;
        }
        for (name, target_dir) in wanted {
            let link_path = dir_path.join(name);
            if fs::symlink_metadata(&link_path).is_ok() {
                if !is_owned_skill_link(
                    &link_path,
                    entry.links.get(name).map(String::as_str),
                    &store_root,
                ) {
                    conflicts.push(name.clone());
                    continue;
                }
                if fs::read_link(&link_path).is_ok_and(|cur| cur == Path::new(target_dir)) {
                    next_links.insert(name.clone(), target_dir.clone());
                    continue;
                }
                remove_link_entry(&link_path);
            }
            match create_dir_link(Path::new(target_dir), &link_path) {
                Ok(()) => {
                    next_links.insert(name.clone(), target_dir.clone());
                }
                Err(err) => {
                    errors.insert(agent_id.clone(), sanitize_plain_text(&err.to_string(), 300));
                }
            }
        }
        conflicts.sort();
        entry.links = next_links;
        if !conflicts.is_empty() {
            conflicts_by_agent.insert(agent_id.clone(), conflicts);
        }
    }

    save_skill_terminal_ledger(profile, &ledger)?;
    build_terminal_rows_with_state(settings, &home, &ledger, &conflicts_by_agent, &errors)
}

fn build_terminal_rows_with_state(
    settings: &MarketSettings,
    home: &Path,
    ledger: &HashMap<String, SkillTerminalLedgerEntry>,
    conflicts: &HashMap<String, Vec<String>>,
    errors: &HashMap<String, String>,
) -> Result<Vec<Value>, &'static str> {
    let mut rows = Vec::new();
    for agent in &settings.agents {
        let Some(default_dir) =
            skill_terminal_dir_for_agent(&agent.id, home, agent.config_dir.as_deref())
        else {
            continue;
        };
        let entry = ledger.get(&agent.id);
        let on = entry.is_some_and(|e| e.on);
        let dir_str = entry
            .map(|e| e.dir.as_str())
            .filter(|d| !d.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| default_dir.to_string_lossy().into_owned());
        rows.push(json!({
            "agentId": agent.id,
            "dirShort": home_short(&dir_str),
            "on": on,
            "syncedCount": if on { entry.map_or(0, |e| e.links.len()) } else { 0 },
            "conflicts": if on { conflicts.get(&agent.id).cloned().unwrap_or_default() } else { Vec::new() },
            "error": errors.get(&agent.id),
        }));
    }
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Persisted `state/mcp-terminal.json`, `state/projects.json`, `state/mcp-discovery.json`
// ---------------------------------------------------------------------------

pub(crate) fn load_mcp_terminal_summary(
    profile: &Path,
) -> Result<(Vec<Value>, Value), &'static str> {
    let path = profile.join("state").join("mcp-terminal.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok((
            Vec::new(),
            json!({ "activeCount": 0, "totalCount": 0, "activeTargets": [] }),
        ));
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(REQUEST_FAILED);
    }
    let targets = obj
        .get("targets")
        .and_then(Value::as_object)
        .ok_or(REQUEST_FAILED)?;
    let mut rows = Vec::new();
    let mut active_targets = Vec::new();
    for (target, raw) in targets {
        let Some(rec) = raw.as_object() else {
            continue;
        };
        let on = rec.get("on").and_then(Value::as_bool).unwrap_or(false);
        let label = target
            .strip_prefix("app:")
            .and_then(mcp_terminal_app_label)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format_harness_label(target));
        let path_short = rec
            .get("path")
            .and_then(Value::as_str)
            .map(home_short)
            .unwrap_or_default();
        if on {
            active_targets.push(json!({ "target": target, "label": label }));
        }
        rows.push(json!({
            "target": target,
            "label": label,
            "on": on,
            "pathShort": path_short,
            "drift": false,
            "error": Value::Null,
        }));
    }
    let summary = json!({
        "activeCount": active_targets.len(),
        "totalCount": rows.len(),
        "activeTargets": active_targets,
    });
    Ok((rows, summary))
}

pub(crate) fn deterministic_project_handle(project_path: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"srvproj\0");
    hasher.update(project_path.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity("srvproj_".len() + 32);
    out.push_str("srvproj_");
    for b in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Loads `(handle, display_name, raw_path)` triples from `<profile>/state/projects.json`.
pub(crate) fn load_profile_project_handles(
    profile: &Path,
) -> Result<Vec<(String, String, String)>, &'static str> {
    let path = profile.join("state").join("projects.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(Vec::new());
    };
    let Some(list) = val.get("projects").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in list {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(raw_path) = obj.get("path").and_then(Value::as_str) else {
            continue;
        };
        if raw_path.is_empty() || !seen.insert(raw_path.to_owned()) {
            continue;
        }
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|s| sanitize_plain_text(s, 120))
            .unwrap_or_else(|| {
                Path::new(raw_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|s| sanitize_plain_text(s, 120))
                    .unwrap_or_else(|| "project".to_owned())
            });
        out.push((
            deterministic_project_handle(raw_path),
            name,
            raw_path.to_owned(),
        ));
    }
    Ok(out)
}

pub(crate) fn load_mcp_discovery_notice(profile: &Path) -> Result<Value, &'static str> {
    let path = profile.join("state").join("mcp-discovery.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(json!({
            "action": "mcpDiscoveryNotice",
            "notice": Value::Null,
            "newCount": 0,
            "totalCount": 0,
            "errorCount": 0,
        }));
    };
    let obj = val.as_object().ok_or(REQUEST_FAILED)?;
    let servers = obj
        .get("servers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let errors = obj
        .get("errors")
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    let dismissed: HashSet<&str> = obj
        .get("dismissed")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let new_count = servers
        .iter()
        .filter(|row| row.get("isNew").and_then(Value::as_bool) == Some(true))
        .count();
    let notice = obj
        .get("notice")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && new_count > 0 && !dismissed.contains(id));
    Ok(json!({
        "action": "mcpDiscoveryNotice",
        "notice": notice,
        "newCount": new_count,
        "totalCount": servers.len(),
        "errorCount": errors,
    }))
}

pub(crate) fn dismiss_mcp_discovery_notice(
    profile: &Path,
    notice_id: &str,
) -> Result<(), &'static str> {
    let path = profile.join("state").join("mcp-discovery.json");
    let mut val = read_checked_json(&path, MAX_STATE_JSON_BYTES)?
        .unwrap_or_else(|| json!({ "version": 1, "dismissed": [] }));
    let obj = val.as_object_mut().ok_or(REQUEST_FAILED)?;
    let dismissed = obj
        .entry("dismissed".to_owned())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or(REQUEST_FAILED)?;
    if !dismissed.iter().any(|v| v.as_str() == Some(notice_id)) {
        dismissed.push(Value::String(notice_id.to_owned()));
    }
    if obj.get("notice").and_then(Value::as_str) == Some(notice_id) {
        obj.insert("notice".to_owned(), Value::Null);
    }
    write_json_atomic(&path, &val)
}

// ---------------------------------------------------------------------------
// Local skill directory comparison, copy, rollback cleanup & avatar install
// ---------------------------------------------------------------------------

const MAX_LOCAL_COPY_FILES: usize = 500;
const MAX_LOCAL_COPY_BYTES: u64 = 16 * 1024 * 1024;
const AVATAR_PACK_MAX_FILES: usize = 150;
const AVATAR_PACK_MAX_BYTES: u64 = 5 * 1024 * 1024;

fn hash_skill_dir(dir: &Path) -> Result<String, &'static str> {
    let Some(tree) = read_skill_tree(dir)? else {
        return Err("not_found");
    };
    let mut hasher = Sha256::new();
    for entry in &tree.files {
        hasher.update(entry.path.as_bytes());
        hasher.update(b"\0");
        let full = dir.join(&entry.path);
        let bytes = read_checked_file(&full, MAX_LOCAL_COPY_BYTES)?.ok_or("not_found")?;
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

/// Compares an installed local skill's managed copy against its external source folder.
pub(crate) fn inspect_local_skill_source_status(profile: &Path, skill: &StoredSkill) -> Value {
    let source_path = Path::new(&skill.origin);
    if skill.origin.is_empty() || !source_path.is_absolute() {
        return json!({ "state": "missing", "problem": Value::Null });
    }
    match fs::symlink_metadata(source_path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return json!({ "state": "error", "problem": "Source folder is unavailable." });
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return json!({ "state": "missing", "problem": Value::Null });
        }
        Err(_) => {
            return json!({ "state": "error", "problem": "Could not inspect source folder." });
        }
    }
    let src_hash = match hash_skill_dir(source_path) {
        Ok(h) => h,
        Err("not_found") => return json!({ "state": "missing", "problem": Value::Null }),
        Err(_) => return json!({ "state": "error", "problem": "Invalid skill folder." }),
    };
    let managed = managed_skill_dir(profile, skill);
    let managed_hash = match hash_skill_dir(&managed) {
        Ok(h) => h,
        Err(_) => return json!({ "state": "changed", "problem": Value::Null }),
    };
    if src_hash == managed_hash {
        json!({ "state": "same", "problem": Value::Null })
    } else {
        json!({ "state": "changed", "problem": Value::Null })
    }
}

/// Copies a local directory recursively without following symlinks and enforcing file/byte caps.
pub(crate) fn copy_dir_no_symlinks(
    src: &Path,
    dst: &Path,
    max_files: usize,
    max_bytes: u64,
) -> Result<(usize, u64), &'static str> {
    let meta = fs::symlink_metadata(src).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            "not_found"
        } else {
            REQUEST_FAILED
        }
    })?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    let mut files_count = 0usize;
    let mut total_bytes = 0u64;
    let mut items: Vec<(PathBuf, PathBuf)> = Vec::new();
    collect_copy_files(
        src,
        Path::new(""),
        0,
        max_files,
        max_bytes,
        &mut files_count,
        &mut total_bytes,
        &mut items,
    )?;

    if dst.exists() {
        fs::remove_dir_all(dst).map_err(|_| REQUEST_FAILED)?;
    }
    fs::create_dir_all(dst).map_err(|_| REQUEST_FAILED)?;
    for (src_file, rel) in items {
        let target = dst.join(&rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|_| REQUEST_FAILED)?;
        }
        let bytes = read_checked_file(&src_file, max_bytes)?.ok_or(REQUEST_FAILED)?;
        fs::write(&target, &bytes).map_err(|_| REQUEST_FAILED)?;
    }
    Ok((files_count, total_bytes))
}

#[allow(clippy::too_many_arguments)]
fn collect_copy_files(
    dir: &Path,
    rel_prefix: &Path,
    depth: usize,
    max_files: usize,
    max_bytes: u64,
    files_count: &mut usize,
    total_bytes: &mut u64,
    out: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), &'static str> {
    if depth > MAX_TREE_DEPTH {
        return Err("invalid_request");
    }
    for entry_res in fs::read_dir(dir).map_err(|_| REQUEST_FAILED)? {
        let entry = entry_res.map_err(|_| REQUEST_FAILED)?;
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else {
            continue;
        };
        let lower = name.to_ascii_lowercase();
        let full = entry.path();
        let meta = fs::symlink_metadata(&full).map_err(|_| REQUEST_FAILED)?;
        let is_sym = is_symlink_or_reparse(&meta);
        if SKILL_IGNORED_DIRS.contains(&lower.as_str()) && (meta.is_dir() || is_sym) {
            continue;
        }
        if SKILL_IGNORED_FILES.contains(&lower.as_str()) && meta.is_file() && !is_sym {
            continue;
        }
        if is_sym {
            return Err(OPERATION_RESTRICTED);
        }
        let rel = if rel_prefix.as_os_str().is_empty() {
            PathBuf::from(name)
        } else {
            rel_prefix.join(name)
        };
        if meta.is_dir() {
            collect_copy_files(
                &full,
                &rel,
                depth + 1,
                max_files,
                max_bytes,
                files_count,
                total_bytes,
                out,
            )?;
        } else if meta.is_file() {
            if !is_regular_single_link_file(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            *files_count += 1;
            if *files_count > max_files {
                return Err("invalid_request");
            }
            *total_bytes = total_bytes.saturating_add(meta.len());
            if *total_bytes > max_bytes {
                return Err("invalid_request");
            }
            out.push((full, rel));
        }
    }
    Ok(())
}

pub(crate) fn copy_skill_folder(src: &Path, dst: &Path) -> Result<(usize, u64), &'static str> {
    copy_dir_no_symlinks(src, dst, MAX_LOCAL_COPY_FILES, MAX_LOCAL_COPY_BYTES)
}

pub(crate) fn remove_skill_rollback_entry(
    profile: &Path,
    skill_id: &str,
) -> Result<(), &'static str> {
    let path = profile.join("state").join("market-skill-rollbacks.json");
    let Some(mut val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(());
    };
    let obj = val.as_object_mut().ok_or(REQUEST_FAILED)?;
    let removed = obj
        .get_mut("entries")
        .and_then(Value::as_object_mut)
        .is_some_and(|entries| entries.remove(skill_id).is_some());
    if !removed {
        return Ok(());
    }
    write_json_atomic(&path, &val)
}

/// Validates and installs a Bot avatar pack from a local folder into `<profile>/avatar-packs/<id>/`.
pub(crate) fn install_avatar_pack_folder(
    profile: &Path,
    folder: &Path,
    locale: &str,
) -> Result<InstalledAvatarSummary, &'static str> {
    let _ = validate_profile_dir(profile)?;
    let folder_meta = fs::symlink_metadata(folder).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            "not_found"
        } else {
            REQUEST_FAILED
        }
    })?;
    if is_symlink_or_reparse(&folder_meta) || !folder_meta.is_dir() {
        return Err(OPERATION_RESTRICTED);
    }
    let manifest_val = read_checked_json(&folder.join("avatars.json"), MAX_AVATAR_MANIFEST_BYTES)?
        .ok_or("invalid_request")?;
    let manifest = manifest_val.as_object().ok_or("invalid_request")?;
    if manifest.get("format").and_then(Value::as_i64) != Some(1) {
        return Err("invalid_request");
    }
    let id = manifest
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_valid_avatar_pack_id(s))
        .ok_or("invalid_request")?;
    let raw_name = manifest
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or("invalid_request")?;
    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or("invalid_request")?;
    if !manifest.get("avatars").is_some_and(Value::is_array) {
        return Err("invalid_request");
    }

    let root = profile.join("avatar-packs");
    fs::create_dir_all(&root).map_err(|_| REQUEST_FAILED)?;
    let target_dir = root.join(id);
    let _ = copy_dir_no_symlinks(
        folder,
        &target_dir,
        AVATAR_PACK_MAX_FILES,
        AVATAR_PACK_MAX_BYTES,
    )?;

    let installed_at = current_epoch_ms();
    write_json_atomic(
        &target_dir.join(".kettu-source.json"),
        &json!({
            "source": { "kind": "local" },
            "installedAt": installed_at,
        }),
    )?;

    let resolved_name = resolve_localized_pack_name(manifest, raw_name, locale);
    let clean_name = sanitize_plain_text(&resolved_name, 80);
    let final_name = if clean_name.is_empty() {
        id.to_owned()
    } else {
        clean_name
    };
    Ok(InstalledAvatarSummary {
        id: id.to_owned(),
        name: final_name,
        version: sanitize_plain_text(version, 64),
        installed_at,
    })
}
