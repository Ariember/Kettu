//! Read-only profile state, project-scope matching, and project MCP consent checks.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

use serde_json::{Map, Number, Value, json};
use sha2::{Digest, Sha256};

pub(super) const INVALID_REQUEST: &str = "invalid_request";
pub(super) const INVALID_MCP_CONFIG: &str = "invalid_mcp_config";
pub(super) const UNSUPPORTED_MCP_TRANSPORT: &str = "unsupported_mcp_transport";
pub(super) const UNSUPPORTED_MCP_FEATURE: &str = "unsupported_mcp_feature";
pub(super) const MCP_CREDENTIALS_REQUIRED: &str = "mcp_credentials_required";
pub(super) const PROJECT_MCP_UNAPPROVED: &str = "project_mcp_unapproved";
pub(super) const OPERATION_RESTRICTED: &str = "operation_restricted";
pub(super) const UNSUPPORTED_AGENT: &str = "unsupported_agent";

pub(super) const MAX_SETTINGS_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STATE_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PROJECT_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MCP_PROJECTS: usize = 200;
const MAX_SCOPE_PATH_CHARS: usize = 4_096;
const MAX_PROJECT_DECLARED_SERVERS: usize = 64;
const PROJECT_MCP_VERSION: i64 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct McpProjects {
    pub(super) mode: ProjectScopeMode,
    pub(super) paths: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ProjectScopeMode {
    Only,
    Except,
}

#[derive(Clone, Debug)]
pub(super) enum ProjectServerSpec {
    Http {
        transport: String,
        url: String,
        headers: Vec<(String, String)>,
    },
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct ApprovedProjectServer {
    pub(super) name: String,
    pub(super) spec: ProjectServerSpec,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ConfigFormat {
    Standard,
    Opencode,
    Vscode,
    Zed,
    Toml,
}

const PROJECT_MCP_FILES: &[(&str, ConfigFormat)] = &[
    (".mcp.json", ConfigFormat::Standard),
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

struct DeclaredProjectServer {
    name: String,
    digest: String,
    names_digest: String,
    spec: ProjectServerSpec,
    files: Vec<&'static str>,
}

pub(super) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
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

fn is_single_link_file(meta: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return false;
        }
    }
    let _ = meta;
    true
}

fn open_checked_regular_file(path: &Path, lmeta: &Metadata) -> Result<File, &'static str> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| INVALID_MCP_CONFIG)?;
    let fmeta = file.metadata().map_err(|_| INVALID_MCP_CONFIG)?;
    if is_symlink_or_reparse(&fmeta) || !is_single_link_file(&fmeta) {
        return Err(OPERATION_RESTRICTED);
    }
    if !fmeta.is_file() {
        return Err(INVALID_MCP_CONFIG);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return Err(OPERATION_RESTRICTED);
        }
    }
    let _ = lmeta;
    Ok(file)
}

pub(super) fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    let Some(raw) = profile.to_str() else {
        return Err(INVALID_MCP_CONFIG);
    };
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return Err(INVALID_MCP_CONFIG);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if !meta.is_dir() {
                return Err(INVALID_MCP_CONFIG);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(INVALID_MCP_CONFIG),
    }
}

fn read_checked_file(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(INVALID_MCP_CONFIG),
    };
    if is_symlink_or_reparse(&meta) || !is_single_link_file(&meta) {
        return Err(OPERATION_RESTRICTED);
    }
    if !meta.is_file() || meta.len() > max_bytes {
        return Err(INVALID_MCP_CONFIG);
    }
    let file = open_checked_regular_file(path, &meta)?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| INVALID_MCP_CONFIG)?;
    if buf.len() as u64 > max_bytes {
        return Err(INVALID_MCP_CONFIG);
    }
    Ok(Some(buf))
}

pub(super) fn read_checked_json(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
    let Some(bytes) = read_checked_file(path, max_bytes)? else {
        return Ok(None);
    };
    let text = String::from_utf8(bytes).map_err(|_| INVALID_MCP_CONFIG)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let val: Value = serde_json::from_str(trimmed).map_err(|_| INVALID_MCP_CONFIG)?;
    Ok(Some(val))
}

fn check_state_dir(profile: &Path) -> Result<bool, &'static str> {
    let dir = profile.join("state");
    match fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if !meta.is_dir() {
                return Err(INVALID_MCP_CONFIG);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(INVALID_MCP_CONFIG),
    }
}

/// Checks whether `<profile>/market-keys.json` exists without ever opening or reading secrets.
pub(super) fn market_keys_exists(profile: &Path) -> Result<bool, &'static str> {
    let path = profile.join("market-keys.json");
    match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            Ok(true)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(INVALID_MCP_CONFIG),
    }
}

/// Returns server ids in `<profile>/state/mcp-tools.json` with unaccepted tool changes (`since != null`).
pub(super) fn load_held_tool_servers(profile: &Path) -> Result<HashSet<String>, &'static str> {
    if !check_state_dir(profile)? {
        return Ok(HashSet::new());
    }
    let path = profile.join("state").join("mcp-tools.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(HashSet::new());
    };
    let obj = val.as_object().ok_or(INVALID_MCP_CONFIG)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(INVALID_MCP_CONFIG);
    }
    let servers = obj
        .get("servers")
        .and_then(Value::as_object)
        .ok_or(INVALID_MCP_CONFIG)?;
    let mut held = HashSet::new();
    for (id, entry) in servers {
        let Some(entry_obj) = entry.as_object() else {
            return Err(INVALID_MCP_CONFIG);
        };
        let since = entry_obj.get("since").ok_or(INVALID_MCP_CONFIG)?;
        match since {
            Value::Null => {}
            Value::Number(_) => {
                held.insert(id.clone());
            }
            _ => return Err(INVALID_MCP_CONFIG),
        }
    }
    Ok(held)
}

/// Checks `<profile>/state/mcp-terminal.json` for an active bridge takeover on `agent` or `harness`.
pub(super) fn has_active_terminal_takeover(
    profile: &Path,
    agent: &str,
    harness: &str,
) -> Result<bool, &'static str> {
    if !check_state_dir(profile)? {
        return Ok(false);
    }
    let path = profile.join("state").join("mcp-terminal.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = val.as_object().ok_or(INVALID_MCP_CONFIG)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(INVALID_MCP_CONFIG);
    }
    let mut saw_table = false;
    for key in ["agents", "targets"] {
        let Some(raw_table) = obj.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let table = raw_table.as_object().ok_or(INVALID_MCP_CONFIG)?;
        saw_table = true;
        for (target_id, entry) in table {
            let entry_obj = entry.as_object().ok_or(INVALID_MCP_CONFIG)?;
            let on = entry_obj
                .get("on")
                .and_then(Value::as_bool)
                .ok_or(INVALID_MCP_CONFIG)?;
            if on && (target_id == agent || target_id == harness) {
                return Ok(true);
            }
        }
    }
    if let Some(raw_apps) = obj.get("apps").filter(|v| !v.is_null()) {
        let apps = raw_apps.as_object().ok_or(INVALID_MCP_CONFIG)?;
        saw_table = true;
        for entry in apps.values() {
            let entry_obj = entry.as_object().ok_or(INVALID_MCP_CONFIG)?;
            let _ = entry_obj
                .get("on")
                .and_then(Value::as_bool)
                .ok_or(INVALID_MCP_CONFIG)?;
        }
    }
    if !saw_table {
        return Err(INVALID_MCP_CONFIG);
    }
    Ok(false)
}

fn is_absolute_path(path: &str, is_windows: bool) -> bool {
    if is_windows {
        let bytes = path.as_bytes();
        let drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/');
        let unc = path.starts_with(r"\\") && path.len() > 2;
        drive || unc
    } else {
        path.starts_with('/')
    }
}

fn is_windows_device_path(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with(r"\\.\")
        || lower.starts_with(r"\??\")
        || lower.starts_with(r"\\?\pipe\")
        || lower.starts_with("//./")
}

pub(super) fn validate_project_path(
    project: &Path,
    is_windows: bool,
) -> Result<String, &'static str> {
    let Some(raw) = project.to_str() else {
        return Err(INVALID_REQUEST);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || raw != trimmed
        || raw.encode_utf16().count() > MAX_SCOPE_PATH_CHARS
        || raw.chars().any(char::is_control)
        || is_windows_device_path(raw)
        || raw.split(['/', '\\']).any(|seg| seg == "..")
        || !is_absolute_path(raw, is_windows)
    {
        return Err(INVALID_REQUEST);
    }
    Ok(raw.to_owned())
}

pub(super) fn parse_mcp_projects(
    val: Option<&Value>,
    is_windows: bool,
) -> Result<Option<McpProjects>, &'static str> {
    let Some(raw) = val.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let obj = raw.as_object().ok_or(INVALID_MCP_CONFIG)?;
    for key in obj.keys() {
        if key != "mode" && key != "paths" {
            return Err(INVALID_MCP_CONFIG);
        }
    }
    let mode = match obj.get("mode").and_then(Value::as_str) {
        Some("only") => ProjectScopeMode::Only,
        Some("except") => ProjectScopeMode::Except,
        _ => return Err(INVALID_MCP_CONFIG),
    };
    let paths_arr = obj
        .get("paths")
        .and_then(Value::as_array)
        .ok_or(INVALID_MCP_CONFIG)?;
    if paths_arr.len() > MAX_MCP_PROJECTS {
        return Err(INVALID_MCP_CONFIG);
    }
    let mut paths = Vec::with_capacity(paths_arr.len());
    let mut seen = HashSet::with_capacity(paths_arr.len());
    for item in paths_arr {
        let p = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
        if p.is_empty()
            || p.encode_utf16().count() > MAX_SCOPE_PATH_CHARS
            || p.chars().any(char::is_control)
            || is_windows_device_path(p)
            || !is_absolute_path(p, is_windows)
        {
            return Err(INVALID_MCP_CONFIG);
        }
        if seen.insert(p) {
            paths.push(p.to_owned());
        }
    }
    Ok(Some(McpProjects { mode, paths }))
}

pub(super) fn normalize_project_key(raw: &str, is_windows: bool) -> String {
    let resolved = fs::canonicalize(raw)
        .ok()
        .and_then(|p| p.into_os_string().into_string().ok())
        .unwrap_or_else(|| raw.to_owned());

    let stripped = if is_windows {
        if let Some(unc) = resolved.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{unc}")
        } else if let Some(rest) = resolved.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            resolved
        }
    } else {
        resolved
    };

    if is_windows {
        let mut s = stripped.replace('/', "\\");
        while s.len() > 3 && s.ends_with('\\') {
            s.pop();
        }
        s.to_lowercase()
    } else {
        let mut s = stripped;
        while s.len() > 1 && s.ends_with('/') {
            s.pop();
        }
        s
    }
}

fn is_path_inside(child: &str, parent: &str, is_windows: bool) -> bool {
    let child_key = normalize_project_key(child, is_windows);
    let parent_key = normalize_project_key(parent, is_windows);
    if child_key == parent_key {
        return true;
    }
    let sep = if is_windows { '\\' } else { '/' };
    let prefix = if parent_key.ends_with(sep) {
        parent_key
    } else {
        format!("{parent_key}{sep}")
    };
    child_key.starts_with(&prefix)
}

pub(super) fn served_in_project(
    projects: Option<&McpProjects>,
    project_path: &str,
    is_windows: bool,
) -> bool {
    let Some(scope) = projects else {
        return true;
    };
    let target = normalize_project_key(project_path, is_windows);
    let listed = scope
        .paths
        .iter()
        .any(|p| normalize_project_key(p, is_windows) == target);
    match scope.mode {
        ProjectScopeMode::Only => listed,
        ProjectScopeMode::Except => !listed,
    }
}

/// Scans project-local MCP config files and checks folder consent in
/// `<profile>/state/project-mcp.json` (version 3), matching `folderServers` and
/// `ProjectMcpAnswers.peekAllowed` in TS.
///
/// Fails closed with:
/// - `PROJECT_MCP_UNAPPROVED` when any declared server has no recorded consent decision.
/// - `OPERATION_RESTRICTED` when an ancestor `.mcp.json` exists outside `project`, when a
///   symlink/reparse/hardlink/escape is detected, or when an explicitly skipped server lives
///   in a project file that `harness` auto-loads directly.
/// - `INVALID_MCP_CONFIG` when a project config or state file is corrupt, oversized, or malformed.
pub(super) fn resolve_project_mcp(
    profile: &Path,
    profile_exists: bool,
    project: &Path,
    project_path: &str,
    harness: &str,
    is_windows: bool,
) -> Result<Vec<ApprovedProjectServer>, &'static str> {
    let declared = scan_project_declared_mcp(project)?;
    if declared.is_empty() {
        return Ok(Vec::new());
    }

    if !profile_exists {
        return Err(PROJECT_MCP_UNAPPROVED);
    }

    let folder_key = resolve_folder_key(profile, project_path, is_windows)?;
    let consent_doc = load_project_mcp_consent(profile)?;
    let folder_entry = consent_doc
        .as_ref()
        .and_then(|doc| find_folder_consent_entry(doc, &folder_key, is_windows));

    let mut approved = Vec::new();
    for server in declared {
        match peek_mcp_allowed(folder_entry, &server)? {
            Some(true) => approved.push(ApprovedProjectServer {
                name: server.name,
                spec: server.spec,
            }),
            Some(false) => {
                if server
                    .files
                    .iter()
                    .any(|rel| harness_auto_loads_project_file(harness, rel))
                {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            None => return Err(PROJECT_MCP_UNAPPROVED),
        }
    }

    Ok(approved)
}

fn harness_auto_loads_project_file(harness: &str, rel: &str) -> bool {
    match harness {
        "claude-code" => rel == ".mcp.json",
        "codex" => rel == ".codex/config.toml",
        "opencode" => matches!(rel, "opencode.json" | "opencode.jsonc"),
        "grok" => matches!(rel, ".mcp.json" | ".cursor/mcp.json" | ".grok/config.toml"),
        "kilo" => matches!(
            rel,
            "kilo.json" | "kilo.jsonc" | "opencode.json" | "opencode.jsonc"
        ),
        "deveco" => matches!(
            rel,
            "deveco.json" | "deveco.jsonc" | ".deveco/deveco.json" | ".deveco/deveco.jsonc"
        ),
        "kiro" => rel == ".kiro/settings/mcp.json",
        "pi" => rel == ".pi/mcp.json",
        "gemini" => rel == ".gemini/settings.json",
        "qwen" => rel == ".qwen/settings.json",
        "cursor" => rel == ".cursor/mcp.json",
        "droid" => rel == ".factory/mcp.json",
        "qoder" | "qoder-cn" => rel == ".qoder/settings.json",
        "trae" => rel == ".trae/traecli.toml",
        "gitlab-duo" => rel == ".gitlab/duo/mcp.json",
        _ => false,
    }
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

fn resolve_folder_key(
    profile: &Path,
    project_path: &str,
    is_windows: bool,
) -> Result<String, &'static str> {
    let target_key = normalize_project_key(project_path, is_windows);
    if !check_state_dir(profile)? {
        return Ok(target_key);
    }
    let sessions_path = profile.join("state").join("sessions.json");
    let Some(val) = read_checked_json(&sessions_path, MAX_STATE_JSON_BYTES)? else {
        return Ok(target_key);
    };
    let Some(arr) = val.get("sessions").and_then(Value::as_array) else {
        return Ok(target_key);
    };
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
        let matches_path = normalize_project_key(wt_path, is_windows) == target_key;
        let matches_cwd = wt
            .get("cwd")
            .and_then(Value::as_str)
            .is_some_and(|c| !c.is_empty() && normalize_project_key(c, is_windows) == target_key);
        let matches_repos = wt
            .get("repositories")
            .and_then(Value::as_array)
            .filter(|repos| !repos.is_empty())
            .is_some_and(|repos| {
                is_path_inside(project_path, wt_path, is_windows)
                    || repos.iter().any(|repo| {
                        repo.get("path").and_then(Value::as_str).is_some_and(|rp| {
                            normalize_project_key(rp, is_windows) == target_key
                                || is_path_inside(project_path, rp, is_windows)
                        })
                    })
            });
        if matches_path || matches_cwd || matches_repos {
            return Ok(normalize_project_key(session_project, is_windows));
        }
    }
    Ok(target_key)
}

fn load_project_mcp_consent(profile: &Path) -> Result<Option<Map<String, Value>>, &'static str> {
    if !check_state_dir(profile)? {
        return Ok(None);
    }
    let path = profile.join("state").join("project-mcp.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or(INVALID_MCP_CONFIG)?;
    if obj.get("version").and_then(Value::as_i64) != Some(PROJECT_MCP_VERSION) {
        return Err(INVALID_MCP_CONFIG);
    }
    let folders = obj
        .get("folders")
        .and_then(Value::as_object)
        .ok_or(INVALID_MCP_CONFIG)?;
    Ok(Some(folders.clone()))
}

fn find_folder_consent_entry<'a>(
    folders: &'a Map<String, Value>,
    folder_key: &str,
    is_windows: bool,
) -> Option<&'a Value> {
    if let Some(exact) = folders.get(folder_key) {
        return Some(exact);
    }
    folders
        .iter()
        .find(|(k, _)| normalize_project_key(k, is_windows) == folder_key)
        .map(|(_, v)| v)
}

fn peek_mcp_allowed(
    folder_val: Option<&Value>,
    server: &DeclaredProjectServer,
) -> Result<Option<bool>, &'static str> {
    let Some(raw_entry) = folder_val else {
        return Ok(None);
    };
    let entry = raw_entry.as_object().ok_or(INVALID_MCP_CONFIG)?;

    let servers_map = entry
        .get("servers")
        .and_then(Value::as_object)
        .ok_or(INVALID_MCP_CONFIG)?;
    if let Some(val) = servers_map.get(&server.digest) {
        let allowed = val.as_bool().ok_or(INVALID_MCP_CONFIG)?;
        return Ok(Some(allowed));
    }

    if let Some(raw_earlier) = entry.get("earlier").filter(|v| !v.is_null()) {
        let earlier = raw_earlier.as_object().ok_or(INVALID_MCP_CONFIG)?;
        if let Some(val) = earlier.get(&server.names_digest) {
            let allowed = val.as_bool().ok_or(INVALID_MCP_CONFIG)?;
            return Ok(Some(allowed));
        }
    }

    if let Some(raw_named) = entry.get("named").filter(|v| !v.is_null()) {
        let named = raw_named.as_object().ok_or(INVALID_MCP_CONFIG)?;
        let skip = named
            .get("skip")
            .and_then(Value::as_array)
            .ok_or(INVALID_MCP_CONFIG)?;
        let use_list = named
            .get("use")
            .and_then(Value::as_array)
            .ok_or(INVALID_MCP_CONFIG)?;
        for item in skip {
            let s = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
            if s == server.name {
                return Ok(Some(false));
            }
        }
        for item in use_list {
            let s = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
            if s == server.name {
                return Ok(Some(true));
            }
        }
    }

    match entry.get("all") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Bool(true)) => Ok(Some(true)),
        Some(_) => Err(INVALID_MCP_CONFIG),
    }
}

fn scan_project_declared_mcp(project: &Path) -> Result<Vec<DeclaredProjectServer>, &'static str> {
    let real_root = match fs::canonicalize(project) {
        Ok(p) => p,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(INVALID_MCP_CONFIG),
    };
    if !real_root.is_dir() {
        return Ok(Vec::new());
    }
    if has_ancestor_mcp_json(&real_root) || (project != real_root && has_ancestor_mcp_json(project))
    {
        return Err(OPERATION_RESTRICTED);
    }

    let mut out: Vec<DeclaredProjectServer> = Vec::new();
    let mut by_digest: HashMap<String, usize> = HashMap::new();
    let mut claude_names: HashSet<String> = HashSet::new();

    for &(rel, format) in PROJECT_MCP_FILES {
        let Some(text) = read_project_file(&real_root, rel)? else {
            continue;
        };
        let parsed = parse_project_mcp_file(&text, format)?;
        for (name, spec) in parsed {
            if rel == ".mcp.json" && !claude_names.insert(name.clone()) {
                continue;
            }
            let digest = server_digest(&spec);
            if let Some(&idx) = by_digest.get(&digest) {
                if !out[idx].files.contains(&rel) {
                    out[idx].files.push(rel);
                }
                continue;
            }
            if out.len() >= MAX_PROJECT_DECLARED_SERVERS {
                return Err(INVALID_MCP_CONFIG);
            }
            let names_digest = names_digest(&spec);
            let idx = out.len();
            by_digest.insert(digest.clone(), idx);
            out.push(DeclaredProjectServer {
                name,
                digest,
                names_digest,
                spec,
                files: vec![rel],
            });
        }
    }

    Ok(out)
}

fn read_project_file(real_root: &Path, rel: &str) -> Result<Option<String>, &'static str> {
    let mut cursor = real_root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    let mut leaf_meta: Option<Metadata> = None;
    for (idx, part) in parts.iter().enumerate() {
        cursor.push(part);
        let meta = match fs::symlink_metadata(&cursor) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(INVALID_MCP_CONFIG),
        };
        if idx + 1 < parts.len() {
            if is_symlink_or_reparse(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if !meta.is_dir() {
                return Err(INVALID_MCP_CONFIG);
            }
        } else {
            if is_symlink_or_reparse(&meta) || !is_single_link_file(&meta) {
                return Err(OPERATION_RESTRICTED);
            }
            if !meta.is_file() || meta.len() > MAX_PROJECT_CONFIG_BYTES {
                return Err(INVALID_MCP_CONFIG);
            }
            leaf_meta = Some(meta);
        }
    }

    let real_file = fs::canonicalize(&cursor).map_err(|_| INVALID_MCP_CONFIG)?;
    if !real_file.starts_with(real_root) {
        return Err(OPERATION_RESTRICTED);
    }
    let meta = leaf_meta.ok_or(INVALID_MCP_CONFIG)?;
    let file = open_checked_regular_file(&real_file, &meta)?;
    let mut buf = Vec::with_capacity(meta.len().min(MAX_PROJECT_CONFIG_BYTES) as usize);
    file.take(MAX_PROJECT_CONFIG_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| INVALID_MCP_CONFIG)?;
    if buf.len() as u64 > MAX_PROJECT_CONFIG_BYTES {
        return Err(INVALID_MCP_CONFIG);
    }
    let text = String::from_utf8(buf).map_err(|_| INVALID_MCP_CONFIG)?;
    Ok(Some(text))
}

fn parse_project_mcp_file(
    text: &str,
    format: ConfigFormat,
) -> Result<Vec<(String, ProjectServerSpec)>, &'static str> {
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    if content.trim().is_empty() {
        return Ok(Vec::new());
    }
    if format == ConfigFormat::Toml {
        return parse_toml_mcp_servers(content);
    }
    parse_jsonc_mcp_servers(content, format)
}

fn parse_jsonc_mcp_servers(
    content: &str,
    format: ConfigFormat,
) -> Result<Vec<(String, ProjectServerSpec)>, &'static str> {
    let cleaned = strip_jsonc(content);
    if cleaned.trim().is_empty() {
        return Ok(Vec::new());
    }
    let root: Value = serde_json::from_str(&cleaned).map_err(|_| INVALID_MCP_CONFIG)?;
    let Some(obj) = root.as_object() else {
        return Err(INVALID_MCP_CONFIG);
    };
    let table_val = match format {
        ConfigFormat::Standard => coalesce(obj.get("mcpServers"), obj.get("servers")),
        ConfigFormat::Vscode => coalesce(obj.get("servers"), obj.get("mcpServers")),
        ConfigFormat::Opencode => {
            let mcp = obj.get("mcp");
            match mcp.and_then(Value::as_object) {
                Some(mcp_obj) => coalesce(mcp_obj.get("servers"), mcp),
                None => mcp,
            }
        }
        ConfigFormat::Zed => obj.get("context_servers"),
        ConfigFormat::Toml => unreachable!(),
    };
    let Some(raw_table) = table_val.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let table = raw_table.as_object().ok_or(INVALID_MCP_CONFIG)?;
    let is_zed = format == ConfigFormat::Zed;
    let mut out = Vec::new();
    for (name, raw) in table {
        let transformed = if is_zed {
            transform_zed_entry(raw)
        } else {
            None
        };
        let entry = transformed.as_ref().unwrap_or(raw);
        if let Some(spec) = extract_configured_mcp(name, entry)? {
            out.push((name.clone(), spec));
        }
    }
    Ok(out)
}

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
        TomlNode::Other => Value::Number(Number::from(0u64)),
    }
}

fn parse_toml_mcp_servers(content: &str) -> Result<Vec<(String, ProjectServerSpec)>, &'static str> {
    let parsed: TomlNode = toml::from_str(content).map_err(|_| INVALID_MCP_CONFIG)?;
    let TomlNode::Table(root) = parsed else {
        return Err(INVALID_MCP_CONFIG);
    };
    let Some((_, mcp_servers)) = root.iter().find(|(k, _)| k == "mcp_servers") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    match mcp_servers {
        TomlNode::Table(entries) => {
            for (name, raw) in entries {
                let json_val = toml_node_to_json(raw);
                if let Some(spec) = extract_configured_mcp(name, &json_val)? {
                    out.push((name.clone(), spec));
                }
            }
        }
        TomlNode::Array(items) => {
            for raw in items {
                let TomlNode::Table(fields) = raw else {
                    return Err(INVALID_MCP_CONFIG);
                };
                let Some((_, TomlNode::Str(name))) = fields.iter().find(|(k, _)| k == "name")
                else {
                    return Err(INVALID_MCP_CONFIG);
                };
                let json_val = toml_node_to_json(raw);
                if let Some(spec) = extract_configured_mcp(name, &json_val)? {
                    out.push((name.clone(), spec));
                }
            }
        }
        _ => return Err(INVALID_MCP_CONFIG),
    }
    Ok(out)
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

fn extract_string_map(val: Option<&Value>) -> Result<Vec<(String, String)>, &'static str> {
    let Some(val) = val.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let obj = val.as_object().ok_or(INVALID_MCP_CONFIG)?;
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let s = v.as_str().ok_or(INVALID_MCP_CONFIG)?;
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

fn extract_configured_mcp(
    name: &str,
    raw: &Value,
) -> Result<Option<ProjectServerSpec>, &'static str> {
    if name.trim().is_empty() || name.chars().any(char::is_control) {
        return Err(INVALID_MCP_CONFIG);
    }
    let server = raw.as_object().ok_or(INVALID_MCP_CONFIG)?;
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
        let mut references = Vec::new();
        for (header, variable) in extract_string_map(server.get("env_http_headers"))? {
            if !is_env_ident(&variable) {
                return Err(INVALID_MCP_CONFIG);
            }
            references.push((header, format!("${{{variable}}}")));
        }
        if let Some(bearer_val) = server.get("bearer_token_env_var").filter(|v| !v.is_null()) {
            let bearer = bearer_val.as_str().ok_or(INVALID_MCP_CONFIG)?;
            if !is_env_ident(bearer) {
                return Err(INVALID_MCP_CONFIG);
            }
            references.push(("Authorization".to_owned(), format!("Bearer ${{{bearer}}}")));
        }
        let mut combined = extract_string_map(server.get("headers"))?;
        combined.extend(extract_string_map(server.get("http_headers"))?);
        combined.extend(references);
        let headers = dedup_kv(combined, true);
        let is_sse = server.get("type").and_then(Value::as_str) == Some("sse")
            || server.get("transport").and_then(Value::as_str) == Some("sse");
        return Ok(Some(ProjectServerSpec::Http {
            transport: if is_sse {
                "sse".to_owned()
            } else {
                "streamable-http".to_owned()
            },
            url: url.to_owned(),
            headers,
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
    let command = command_val
        .and_then(Value::as_str)
        .ok_or(INVALID_MCP_CONFIG)?;
    if command.trim().is_empty() {
        return Err(INVALID_MCP_CONFIG);
    }

    let args = if let Some(words) = command_words {
        let mut out = Vec::with_capacity(words.len().saturating_sub(1));
        for item in words.iter().skip(1) {
            let s = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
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
                    let s = item.as_str().ok_or(INVALID_MCP_CONFIG)?;
                    out.push(s.to_owned());
                }
                out
            }
            Some(_) => return Err(INVALID_MCP_CONFIG),
        }
    };

    let env_val = coalesce(
        coalesce(command_obj.and_then(|o| o.get("env")), server.get("env")),
        server.get("environment"),
    );
    let env = dedup_kv(extract_string_map(env_val)?, false);
    Ok(Some(ProjectServerSpec::Stdio {
        command: command.to_owned(),
        args,
        env,
    }))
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

pub(super) fn server_digest(spec: &ProjectServerSpec) -> String {
    match spec {
        ProjectServerSpec::Stdio { command, args, env } => {
            let mut entries: Vec<(&str, &str)> =
                env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            entries.sort_by(|a, b| cmp_utf16(a.0, b.0));
            let pairs: Vec<Value> = entries.into_iter().map(|(k, v)| json!([k, v])).collect();
            sha256_json_hex(&json!(["stdio", command, args, pairs]))
        }
        ProjectServerSpec::Http {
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

pub(super) fn names_digest(spec: &ProjectServerSpec) -> String {
    match spec {
        ProjectServerSpec::Stdio { command, args, env } => {
            let mut names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
            names.sort_by(|a, b| cmp_utf16(a, b));
            sha256_json_hex(&json!(["stdio", command, args, names]))
        }
        ProjectServerSpec::Http {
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

fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    no_comments.push(b'\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0;
    in_str = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_str {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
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

    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}
