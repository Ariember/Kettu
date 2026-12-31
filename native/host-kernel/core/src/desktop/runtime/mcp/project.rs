//! Read-only profile state, project-scope matching, and project MCP trust checks.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::Path;

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

pub(super) const NEEDS_HOST: &str = "needs_host";
pub(super) const INVALID_REQUEST: &str = "invalid_request";

pub(super) const MAX_SETTINGS_BYTES: u64 = 8 * 1024 * 1024;
const MAX_STATE_JSON_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PROJECT_CONFIG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MCP_PROJECTS: usize = 200;
const MAX_SCOPE_PATH_CHARS: usize = 4_096;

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

#[derive(Deserialize)]
#[serde(untagged)]
enum TomlMcpServers {
    Table(HashMap<String, IgnoredAny>),
    Array(Vec<IgnoredAny>),
}

#[derive(Deserialize)]
struct TomlMcpDoc {
    mcp_servers: Option<TomlMcpServers>,
}

fn is_symlink_or_reparse(meta: &Metadata) -> bool {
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

fn is_regular_single_link_file(meta: &Metadata) -> bool {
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

pub(super) fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    let Some(raw) = profile.to_str() else {
        return Err(NEEDS_HOST);
    };
    if raw.is_empty() || raw.chars().any(char::is_control) {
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

fn read_checked_file(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, &'static str> {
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
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| NEEDS_HOST)?;
    if buf.len() as u64 > max_bytes {
        return Err(NEEDS_HOST);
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
    let text = String::from_utf8(bytes).map_err(|_| NEEDS_HOST)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let val: Value = serde_json::from_str(trimmed).map_err(|_| NEEDS_HOST)?;
    Ok(Some(val))
}

fn check_state_dir(profile: &Path) -> Result<bool, &'static str> {
    let dir = profile.join("state");
    match fs::symlink_metadata(&dir) {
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

/// Checks whether `<profile>/market-keys.json` exists without ever opening or reading secrets.
pub(super) fn market_keys_exists(profile: &Path) -> Result<bool, &'static str> {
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

/// Returns server ids in `<profile>/state/mcp-tools.json` with unaccepted tool changes (`since != null`).
pub(super) fn load_held_tool_servers(profile: &Path) -> Result<HashSet<String>, &'static str> {
    if !check_state_dir(profile)? {
        return Ok(HashSet::new());
    }
    let path = profile.join("state").join("mcp-tools.json");
    let Some(val) = read_checked_json(&path, MAX_STATE_JSON_BYTES)? else {
        return Ok(HashSet::new());
    };
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let servers = obj
        .get("servers")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let mut held = HashSet::new();
    for (id, entry) in servers {
        let Some(entry_obj) = entry.as_object() else {
            return Err(NEEDS_HOST);
        };
        let since = entry_obj.get("since").ok_or(NEEDS_HOST)?;
        match since {
            Value::Null => {}
            Value::Number(_) => {
                held.insert(id.clone());
            }
            _ => return Err(NEEDS_HOST),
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
    let obj = val.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_i64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let mut saw_table = false;
    for key in ["agents", "targets"] {
        let Some(raw_table) = obj.get(key) else {
            continue;
        };
        let table = raw_table.as_object().ok_or(NEEDS_HOST)?;
        saw_table = true;
        for (target_id, entry) in table {
            let entry_obj = entry.as_object().ok_or(NEEDS_HOST)?;
            let on = entry_obj
                .get("on")
                .and_then(Value::as_bool)
                .ok_or(NEEDS_HOST)?;
            if on && (target_id == agent || target_id == harness) {
                return Ok(true);
            }
        }
    }
    if !saw_table {
        return Err(NEEDS_HOST);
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
    let Some(raw) = val else {
        return Ok(None);
    };
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    for key in obj.keys() {
        if key != "mode" && key != "paths" {
            return Err(NEEDS_HOST);
        }
    }
    let mode = match obj.get("mode").and_then(Value::as_str) {
        Some("only") => ProjectScopeMode::Only,
        Some("except") => ProjectScopeMode::Except,
        _ => return Err(NEEDS_HOST),
    };
    let paths_arr = obj
        .get("paths")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    if paths_arr.len() > MAX_MCP_PROJECTS {
        return Err(NEEDS_HOST);
    }
    let mut paths = Vec::with_capacity(paths_arr.len());
    let mut seen = HashSet::with_capacity(paths_arr.len());
    for item in paths_arr {
        let p = item.as_str().ok_or(NEEDS_HOST)?;
        if p.is_empty()
            || p.encode_utf16().count() > MAX_SCOPE_PATH_CHARS
            || p.chars().any(char::is_control)
            || is_windows_device_path(p)
            || !is_absolute_path(p, is_windows)
        {
            return Err(NEEDS_HOST);
        }
        if seen.insert(p) {
            paths.push(p.to_owned());
        }
    }
    Ok(Some(McpProjects { mode, paths }))
}

fn normalize_project_key(raw: &str, is_windows: bool) -> String {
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

/// Detects whether `project` declares project-local MCP servers in any supported config file.
/// Fails closed with `Err("needs_host")` on unreadable/malformed files so project consent and
/// router-managed project MCP servers are never bypassed.
pub(super) fn has_project_declared_mcp(project: &Path) -> Result<bool, &'static str> {
    let real_root = match fs::canonicalize(project) {
        Ok(p) => p,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(NEEDS_HOST),
    };
    if !real_root.is_dir() {
        return Ok(false);
    }

    for &(rel, format) in PROJECT_MCP_FILES {
        let Some(text) = read_project_file(&real_root, rel)? else {
            continue;
        };
        if project_file_declares_mcp(&text, format)? {
            return Ok(true);
        }
    }

    Ok(false)
}

fn read_project_file(real_root: &Path, rel: &str) -> Result<Option<String>, &'static str> {
    let mut cursor = real_root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    let mut final_len = 0u64;
    for (idx, part) in parts.iter().enumerate() {
        cursor.push(part);
        let meta = match fs::symlink_metadata(&cursor) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(NEEDS_HOST),
        };
        if idx + 1 < parts.len() {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
        } else {
            if !is_regular_single_link_file(&meta) || meta.len() > MAX_PROJECT_CONFIG_BYTES {
                return Err(NEEDS_HOST);
            }
            final_len = meta.len();
        }
    }

    let real_file = fs::canonicalize(&cursor).map_err(|_| NEEDS_HOST)?;
    if !real_file.starts_with(real_root) {
        return Err(NEEDS_HOST);
    }
    let file = File::open(&real_file).map_err(|_| NEEDS_HOST)?;
    let mut buf = Vec::with_capacity(final_len.min(MAX_PROJECT_CONFIG_BYTES) as usize);
    file.take(MAX_PROJECT_CONFIG_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| NEEDS_HOST)?;
    if buf.len() as u64 > MAX_PROJECT_CONFIG_BYTES {
        return Err(NEEDS_HOST);
    }
    let text = String::from_utf8(buf).map_err(|_| NEEDS_HOST)?;
    Ok(Some(text))
}

fn project_file_declares_mcp(text: &str, format: ConfigFormat) -> Result<bool, &'static str> {
    let content = text.strip_prefix('\u{feff}').unwrap_or(text);
    if content.trim().is_empty() {
        return Ok(false);
    }
    if format == ConfigFormat::Toml {
        let parsed: TomlMcpDoc = toml::from_str(content).map_err(|_| NEEDS_HOST)?;
        return Ok(match parsed.mcp_servers {
            Some(TomlMcpServers::Table(map)) => !map.is_empty(),
            Some(TomlMcpServers::Array(arr)) => !arr.is_empty(),
            None => false,
        });
    }

    let cleaned = strip_jsonc(content);
    let root: Value = serde_json::from_str(&cleaned).map_err(|_| NEEDS_HOST)?;
    let Some(obj) = root.as_object() else {
        return Ok(false);
    };
    let table_key = match format {
        ConfigFormat::Standard => "mcpServers",
        ConfigFormat::Opencode => "mcp",
        ConfigFormat::Vscode => "servers",
        ConfigFormat::Zed => "context_servers",
        ConfigFormat::Toml => unreachable!(),
    };
    match obj.get(table_key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Object(map)) => Ok(!map.is_empty()),
        Some(Value::Array(arr)) => Ok(!arr.is_empty()),
        Some(_) => Err(NEEDS_HOST),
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
