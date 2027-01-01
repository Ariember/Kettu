//! Session Import 2.0 disk discovery, ephemeral preview, isolated CLI config-dir
//! discovery/registration, and idempotent session import (Tier A / B / C + batch).
//!
//! Mirrors `src/agent-host/session-import/{config-dirs,discovery-service,core-cli-readers,
//! other-cli-readers,zcode-reader,cline-cursor-readers}.ts`,
//! `src/agent-host/sessions/imports.ts`, and `src/agent-host/host.ts` (`registerImportConfigDir`).

mod antigravity;
mod cursor;
mod outside;
mod protocol;
mod sqlite;

#[cfg(test)]
pub(super) use antigravity::resolve_agy_app_data_dir;
#[cfg(test)]
pub(super) use protocol::{
    AcpCommandSpec, fork_acp_session_with_command, install_test_acp_resolver,
    list_sessions_with_command,
};

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::desktop::account::store::{
    check_profile_dir, ensure_private_dir, is_symlink_or_reparse, read_checked_file,
    write_file_atomic,
};
use crate::desktop::agents::catalog::{
    AGENT_COLORS, AGENT_NAME_CHARS, MULTI_AGENT_HARNESSES, find_harness, harness_of, is_agent_id,
    is_harness_id,
};
use crate::desktop::catalog::session_write_guard;
use crate::desktop::threads::create_if_missing as create_threads_db_if_missing;

use super::contract::{
    DEFAULT_DISCOVER_LIMIT, MAX_DISCOVER_LIMIT, canonical_config_dir_key,
    canonicalize_existing_ancestor, normalize_local_path, opens_in_any_folder, parse_resume_query,
    path_basename, path_key, random_hex, random_uuid_v4, same_path, session_import_dedupe_key,
    slice_chars,
};
use super::detect::DetectEnv;
use super::worktree::{WorktreeAttributor, attribute_directory};

pub const DISK_DISCOVERY_HARNESSES: &[&str] = &[
    "claude-code",
    "codex",
    "opencode",
    "pi",
    "omp",
    "antigravity",
    "gemini",
    "copilot",
    "codebuddy",
    "deepseek",
    "kimi",
    "minimax",
    "grok",
    "qoder",
    "qoder-cn",
    "zcode",
    "cline",
    "cursor",
];

const MAX_PROJECTS_JSON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SETTINGS_JSON_BYTES: u64 = 8 * 1024 * 1024;
const DEFAULT_HEAD_BYTES: usize = 64 * 1024;
const DEFAULT_TAIL_BYTES: usize = 64 * 1024;
const MAX_JSON_READ_BYTES: u64 = 4 * 1024 * 1024;
const MAX_REPLICA_TURNS: usize = 500;
const MAX_REPLICA_TEXT_CHARS: usize = 200_000;
const MAX_TITLE_CHARS: usize = 140;
const MAX_SNIPPET_CHARS: usize = 240;
const MAX_PREVIEW_TEXT_CHARS: usize = 2_000;
const MAX_SCAN_FILES_PER_TARGET: usize = 2_000;
const THREAD_DB_SCHEMA_VERSION: i64 = 20;

const SKIP_DISCOVERY_SUBDIRS: &[&str] = &[
    ".git",
    "node_modules",
    "cache",
    "plugins",
    "backups",
    "downloads",
    "tmp",
    "logs",
    "file-history",
    "shell-snapshots",
    "session-env",
    "debug",
    "telemetry",
    "todos",
    "plans",
    "ide",
    "statsig",
    "skills",
    "memory",
    "projects",
    "sessions",
    "archived_sessions",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSession {
    pub dedupe_key: String,
    pub harness_id: String,
    pub agent_id: Option<String>,
    pub acp_session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_session_id: Option<String>,
    pub title: Option<String>,
    pub first_prompt: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub model: Option<String>,
    pub message_count: Option<usize>,
    pub cwd: Option<String>,
    pub cwd_exists: bool,
    pub attributed_project_path: Option<String>,
    pub worktree_path: Option<String>,
    pub worktree_branch: Option<String>,
    pub external_worktree: bool,
    pub config_dir: Option<String>,
    pub canonical_config_dir: String,
    pub unregistered_config_dir: bool,
    pub can_register_config_dir: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_agent_name: Option<String>,
    pub tier: String,
    pub history_in_original_tool: bool,
    pub channel: String,
    pub cache: Option<Value>,
    pub held: bool,
    pub imported: bool,
    pub imported_session_id: Option<String>,
    pub imported_project_path: Option<String>,
    #[serde(skip)]
    pub source_file: Option<PathBuf>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnregisteredConfigDir {
    pub harness_id: String,
    pub config_dir: String,
    pub canonical_config_dir: String,
    pub suggested_name: String,
    pub can_register: bool,
    pub session_count: usize,
}

#[derive(Clone, Debug)]
pub struct ReplicaTurn {
    pub role: String,
    pub text: String,
    pub at: Option<i64>,
    pub older_omitted: bool,
}

#[derive(Clone, Debug)]
pub struct DiscoveredConfigTarget {
    pub harness_id: &'static str,
    pub config_dir: String,
    pub canonical_config_dir: String,
    pub is_default: bool,
    pub agent_id: Option<String>,
    pub unregistered: bool,
    pub can_register: bool,
    pub suggested_name: String,
}

#[derive(Clone, Debug)]
pub struct RegisteredAgentSnapshot {
    pub id: String,
    pub harness_id: String,
    pub name: String,
    pub disabled: bool,
    pub config_dir: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DiscoverParams {
    pub project_path: Option<String>,
    pub harness_ids: Option<Vec<String>>,
    pub query: Option<String>,
    pub hide_empty: bool,
    pub hide_imported: bool,
    pub include_unregistered: bool,
    pub include_protocol: bool,
    pub limit: usize,
    pub cursor: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DiscoverResult {
    pub sessions: Vec<DiscoveredSession>,
    pub projects: Vec<Value>,
    pub unregistered_config_dirs: Vec<UnregisteredConfigDir>,
    pub warnings: Vec<Value>,
    pub total: usize,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ImportSessionParams {
    pub agent_id: String,
    pub source_harness_id: String,
    pub acp_session_id: String,
    pub project_path: Option<Option<String>>,
    pub override_cwd: Option<String>,
    pub config_dir: Option<String>,
    pub fork: bool,
    pub tier: Option<String>,
    pub continue_with_agent_id: Option<String>,
    pub auto_add_project: bool,
    pub remote_session_id: Option<String>,
    pub no_project: bool,
    pub title: Option<String>,
    pub model: Option<String>,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub external_worktree: bool,
    pub replica_turns: Option<Vec<ReplicaTurn>>,
    pub source_file_hint: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub enum ImportSessionError {
    CwdMissing {
        missing_cwd: String,
        message: String,
    },
    UnregisteredConfigDir {
        config_dir: String,
        message: String,
    },
    Code(&'static str, String),
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedSessionSummary {
    pub id: String,
    pub title: Option<String>,
    pub project_path: String,
    pub agent_id: String,
    pub scratch: bool,
    #[serde(skip)]
    pub tier: String,
}

#[derive(Clone, Debug)]
struct DiskSessionRecord {
    native_session_id: String,
    remote_session_id: Option<String>,
    title: Option<String>,
    first_prompt: Option<String>,
    created_at_ms: Option<i64>,
    updated_at_ms: Option<i64>,
    model: Option<String>,
    message_count: Option<usize>,
    cwd: Option<String>,
    preferred_tier: &'static str,
    history_in_original_tool: bool,
    cache: Option<Value>,
    held: bool,
    source_file: Option<PathBuf>,
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn supports_disk_discovery(harness_id: &str) -> bool {
    DISK_DISCOVERY_HARNESSES.contains(&harness_id)
}

fn join_platform(base: &str, child: &str, is_windows: bool) -> String {
    if base.is_empty() {
        return normalize_local_path(child, is_windows);
    }
    let sep = if is_windows { '\\' } else { '/' };
    let b = normalize_local_path(base, is_windows);
    let b_trimmed = b.trim_end_matches(sep);
    let c_trimmed = child.trim_start_matches(['/', '\\']);
    if b_trimmed.is_empty() {
        format!("{sep}{c_trimmed}")
    } else if c_trimmed.is_empty() {
        b
    } else {
        format!("{b_trimmed}{sep}{c_trimmed}")
    }
}

fn resolve_against_home(home: &str, raw: &str, is_windows: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return home.to_owned();
    }
    if trimmed == "~" {
        return home.to_owned();
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return join_platform(home, rest, is_windows);
    }
    if Path::new(trimmed).is_absolute() {
        normalize_local_path(trimmed, is_windows)
    } else {
        join_platform(home, trimmed, is_windows)
    }
}

pub fn primary_config_dir_for(harness_id: &str, env: &DetectEnv, chosen: Option<&str>) -> String {
    let home = env.home_dir.as_str();
    let is_win = env.is_windows;
    if let Some(dir) = chosen.map(str::trim).filter(|s| !s.is_empty()) {
        let resolved = resolve_against_home(home, dir, is_win);
        if harness_id == "zcode" && path_basename(&resolved).eq_ignore_ascii_case(".zcode") {
            return Path::new(&resolved)
                .parent()
                .map(|p| normalize_local_path(&p.to_string_lossy(), is_win))
                .unwrap_or(resolved);
        }
        return resolved;
    }
    match harness_id {
        "claude-code" => env
            .get("CLAUDE_CONFIG_DIR")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".claude", is_win)),
        "codex" => env
            .get("CODEX_HOME")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".codex", is_win)),
        "pi" => env
            .get("PI_CODING_AGENT_DIR")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(&join_platform(home, ".pi", is_win), "agent", is_win)),
        "omp" => env
            .get("OMP_AGENT_DIR")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| {
                join_platform(&join_platform(home, ".omp", is_win), "agent", is_win)
            }),
        "zcode" => env
            .get("ZCODE_HOME")
            .or_else(|| env.get("ZCODE_DATA_DIR"))
            .map(|v| {
                let r = resolve_against_home(home, v, is_win);
                if path_basename(&r).eq_ignore_ascii_case(".zcode") {
                    Path::new(&r)
                        .parent()
                        .map(|p| normalize_local_path(&p.to_string_lossy(), is_win))
                        .unwrap_or(r)
                } else {
                    r
                }
            })
            .unwrap_or_else(|| home.to_owned()),
        "antigravity" => env
            .get("ANTIGRAVITY_GEMINI_DIR")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".gemini", is_win)),
        "opencode" => {
            let xdg = env
                .get("XDG_DATA_HOME")
                .map(|v| resolve_against_home(home, v, is_win))
                .unwrap_or_else(|| {
                    join_platform(&join_platform(home, ".local", is_win), "share", is_win)
                });
            join_platform(&xdg, "opencode", is_win)
        }
        "cline" => env
            .get("CLINE_DIR")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".cline", is_win)),
        "cursor" => {
            if let Some(moved) = env.get("CURSOR_CONFIG_DIR") {
                resolve_against_home(home, moved, is_win)
            } else if !env.is_macos && !is_win {
                if let Some(xdg) = env.get("XDG_CONFIG_HOME") {
                    join_platform(&resolve_against_home(home, xdg, false), "cursor", false)
                } else {
                    join_platform(home, ".cursor", false)
                }
            } else {
                join_platform(home, ".cursor", is_win)
            }
        }
        "gemini" => env
            .get("GEMINI_CLI_HOME")
            .map(|v| join_platform(&resolve_against_home(home, v, is_win), ".gemini", is_win))
            .unwrap_or_else(|| join_platform(home, ".gemini", is_win)),
        "copilot" => env
            .get("COPILOT_HOME")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".copilot", is_win)),
        "codebuddy" => env
            .get("CODEBUDDY_CONFIG_DIR")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".codebuddy", is_win)),
        "deepseek" => env
            .get("DSH_HOME")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".dsh", is_win)),
        "kimi" => env
            .get("KIMI_SHARE_DIR")
            .map(|v| resolve_against_home(home, v, is_win))
            .unwrap_or_else(|| join_platform(home, ".kimi", is_win)),
        "qoder" => join_platform(home, ".qoder", is_win),
        "qoder-cn" => join_platform(home, ".qoder-cn", is_win),
        other => join_platform(home, &format!(".{other}"), is_win),
    }
}

pub fn suggest_agent_name_for_config_dir(harness_id: &str, config_dir: &str) -> String {
    let mut leaf = path_basename(config_dir);
    if matches!(
        leaf.to_ascii_lowercase().as_str(),
        ".claude" | ".zcode" | ".gemini" | ".codex"
    ) && let Some(parent) = Path::new(config_dir).parent()
    {
        let p_leaf = path_basename(&parent.to_string_lossy());
        if !p_leaf.is_empty() {
            leaf = p_leaf;
        }
    }
    let no_dots = leaf.trim_start_matches('.');
    let lower = no_dots.to_ascii_lowercase();
    let prefixes = [
        "claude-code-",
        "claude-code_",
        "claude-",
        "claude_",
        "codex-",
        "codex_",
        "zcode-",
        "zcode_",
        "codebuddy-",
        "codebuddy_",
        "deepseek-",
        "deepseek_",
        "dsh-",
        "dsh_",
        "antigravity-",
        "antigravity_",
    ];
    let mut stripped = no_dots;
    for pref in prefixes {
        if lower.starts_with(pref) {
            stripped = &no_dots[pref.len()..];
            break;
        }
    }
    let cleaned = stripped
        .replace(['-', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let label = if !cleaned.is_empty() {
        cleaned
    } else if !no_dots.is_empty() {
        no_dots.to_owned()
    } else {
        harness_id.to_owned()
    };
    slice_chars(&label, AGENT_NAME_CHARS)
}

fn discover_sibling_homes(
    primary_dir: &str,
    env: &DetectEnv,
    prefixes: &[&str],
    has_data: impl Fn(&Path) -> bool,
) -> Vec<String> {
    let is_win = env.is_windows;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(canonical_config_dir_key(
        Some(&canonicalize_existing_ancestor(primary_dir, is_win)),
        is_win,
    ));

    let mut roots = Vec::new();
    if !env.home_dir.is_empty() {
        roots.push(env.home_dir.clone());
    }
    if let Some(parent) = Path::new(primary_dir).parent() {
        let p_str = normalize_local_path(&parent.to_string_lossy(), is_win);
        if !p_str.is_empty() && !roots.iter().any(|r| same_path(r, &p_str, is_win)) {
            roots.push(p_str);
        }
    }

    let mut try_add = |dir: String| {
        let canonical = canonicalize_existing_ancestor(&dir, is_win);
        let key = canonical_config_dir_key(Some(&canonical), is_win);
        if seen.contains(&key) || !has_data(Path::new(&dir)) {
            return;
        }
        seen.insert(key);
        out.push(dir);
    };

    for root in roots {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        let mut names: Vec<String> = rd
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let normalized = name.trim_start_matches('.').to_ascii_lowercase();
            if !prefixes.iter().any(|p| normalized.starts_with(p)) {
                continue;
            }
            let dir = join_platform(&root, &name, is_win);
            let dir_path = Path::new(&dir);
            if !fs::metadata(dir_path).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            if has_data(dir_path) {
                try_add(dir);
                continue;
            }
            let Ok(subs) = fs::read_dir(dir_path) else {
                continue;
            };
            let mut sub_names: Vec<String> = subs
                .flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .collect();
            sub_names.sort();
            for sub_name in sub_names {
                if SKIP_DISCOVERY_SUBDIRS.contains(&sub_name.to_ascii_lowercase().as_str()) {
                    continue;
                }
                let sub = join_platform(&dir, &sub_name, is_win);
                if fs::metadata(&sub).is_ok_and(|m| m.is_dir()) {
                    try_add(sub);
                }
            }
        }
    }
    out
}

fn has_claude_data(dir: &Path) -> bool {
    dir.join("projects").is_dir()
}

fn has_codex_data(dir: &Path) -> bool {
    dir.join("sessions").is_dir()
        || dir.join("archived_sessions").is_dir()
        || dir.join("session_index.jsonl").is_file()
}

fn has_zcode_data(dir: &Path) -> bool {
    let base = if dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(".zcode"))
    {
        dir.to_path_buf()
    } else {
        dir.join(".zcode")
    };
    base.join("cli").join("db").join("db.sqlite").is_file()
        || base.join("v2").join("acp-lazy-sessions.json").is_file()
}

fn has_codebuddy_data(dir: &Path) -> bool {
    dir.join("projects").is_dir()
}

fn has_deepseek_data(dir: &Path) -> bool {
    dir.join("sessions").is_dir()
}

pub fn registered_agents_from_raw(raw_settings: &Value) -> Vec<RegisteredAgentSnapshot> {
    let parsed = match crate::desktop::agents::parse_settings(raw_settings) {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    for spec in crate::desktop::agents::catalog::CATALOG {
        let entry = parsed.agents.get(spec.id);
        let registered = entry
            .is_some_and(|e| e.enabled == Some(true) && !e.uninstalled && !e.hidden)
            || (!parsed.has_agents_key
                && matches!(spec.id, "codex" | "antigravity" | "claude-code"));
        if registered {
            let name = entry
                .and_then(|e| e.name.clone())
                .unwrap_or_else(|| spec.name.to_owned());
            out.push(RegisteredAgentSnapshot {
                id: spec.id.to_owned(),
                harness_id: spec.id.to_owned(),
                name,
                disabled: parsed.disabled_agents.contains(spec.id),
                config_dir: entry.and_then(|e| e.config_dir.clone()),
            });
        }
    }
    for added in &parsed.added_agents {
        out.push(RegisteredAgentSnapshot {
            id: added.id.clone(),
            harness_id: added.harness_id.to_owned(),
            name: added.name.clone(),
            disabled: parsed.disabled_agents.contains(&added.id),
            config_dir: Some(added.config_dir.clone()),
        });
    }
    out
}

pub fn default_agent_from_raw(raw_settings: &Value) -> Option<String> {
    crate::desktop::agents::parse_settings(raw_settings)
        .ok()
        .and_then(|p| p.default_agent)
}

pub fn discover_config_targets_for_harness(
    harness_id: &'static str,
    env: &DetectEnv,
    raw_settings: &Value,
    extra_config_dirs: &[String],
    include_unregistered: bool,
) -> Vec<DiscoveredConfigTarget> {
    let is_win = env.is_windows;
    let default_override = raw_settings
        .pointer(&format!("/agents/{harness_id}/configDir"))
        .and_then(Value::as_str);
    let primary_dir = primary_config_dir_for(harness_id, env, default_override);
    let primary_key = canonical_config_dir_key(
        Some(&canonicalize_existing_ancestor(&primary_dir, is_win)),
        is_win,
    );

    let mut registered_by_key: HashMap<String, (String, String, bool)> = HashMap::new();
    registered_by_key.insert(
        primary_key.clone(),
        (harness_id.to_owned(), primary_dir.clone(), true),
    );

    let mut added_dirs = Vec::new();
    if let Some(arr) = raw_settings.get("addedAgents").and_then(Value::as_array) {
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            if harness_of(id) != harness_id {
                continue;
            }
            let Some(cfg) = obj.get("configDir").and_then(Value::as_str) else {
                continue;
            };
            let dir = primary_config_dir_for(harness_id, env, Some(cfg));
            let key = canonical_config_dir_key(
                Some(&canonicalize_existing_ancestor(&dir, is_win)),
                is_win,
            );
            registered_by_key
                .entry(key)
                .or_insert_with(|| (id.to_owned(), dir.clone(), false));
            added_dirs.push(dir);
        }
    }

    let mut targets = Vec::new();
    let mut seen_keys = HashSet::new();
    let mut add_target = |raw_dir: String, forced_default: bool| {
        let dir = if harness_id == "zcode" && path_basename(&raw_dir).eq_ignore_ascii_case(".zcode")
        {
            Path::new(&raw_dir)
                .parent()
                .map(|p| normalize_local_path(&p.to_string_lossy(), is_win))
                .unwrap_or(raw_dir)
        } else {
            raw_dir
        };
        let key =
            canonical_config_dir_key(Some(&canonicalize_existing_ancestor(&dir, is_win)), is_win);
        if !seen_keys.insert(key.clone()) {
            return;
        }
        let matched = registered_by_key.get(&key);
        let is_default = forced_default || matched.is_some_and(|m| m.2) || key == primary_key;
        let unregistered = matched.is_none();
        if unregistered && !include_unregistered {
            return;
        }
        let can_register = unregistered
            && !is_default
            && MULTI_AGENT_HARNESSES.contains(&harness_id)
            && fs::metadata(&dir).is_ok_and(|m| m.is_dir());
        targets.push(DiscoveredConfigTarget {
            harness_id,
            config_dir: matched.map_or_else(|| dir.clone(), |m| m.1.clone()),
            canonical_config_dir: key,
            is_default,
            agent_id: matched.map(|m| m.0.clone()),
            unregistered,
            can_register,
            suggested_name: suggest_agent_name_for_config_dir(harness_id, &dir),
        });
    };

    add_target(primary_dir.clone(), true);
    for dir in added_dirs {
        add_target(dir, false);
    }
    for extra in extra_config_dirs {
        if !extra.trim().is_empty() {
            add_target(extra.trim().to_owned(), false);
        }
    }

    if include_unregistered {
        let extras = match harness_id {
            "claude-code" => {
                discover_sibling_homes(&primary_dir, env, &["claude"], has_claude_data)
            }
            "codex" => discover_sibling_homes(&primary_dir, env, &["codex"], has_codex_data),
            "zcode" => discover_sibling_homes(&primary_dir, env, &["zcode"], has_zcode_data),
            "codebuddy" => {
                discover_sibling_homes(&primary_dir, env, &["codebuddy"], has_codebuddy_data)
            }
            "deepseek" => {
                discover_sibling_homes(&primary_dir, env, &["dsh", "deepseek"], has_deepseek_data)
            }
            _ => Vec::new(),
        };
        for dir in extras {
            add_target(dir, false);
        }
    }

    targets
}

// ============================================================================
// Bounded I/O & text sanitization helpers for read-only disk session readers
// ============================================================================

struct HeadTailSlice {
    head: String,
    tail: String,
    whole: bool,
    mtime_ms: Option<i64>,
    birthtime_ms: Option<i64>,
}

fn system_time_ms(t: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    let st = t.ok()?;
    let dur = st.duration_since(std::time::UNIX_EPOCH).ok()?;
    i64::try_from(dur.as_millis()).ok()
}

fn read_head_tail(path: &Path, head_bytes: usize, tail_bytes: usize) -> Option<HeadTailSlice> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    let size = meta.len() as usize;
    let mtime_ms = system_time_ms(meta.modified());
    let birthtime_ms = system_time_ms(meta.created());
    let mut file = File::open(path).ok()?;

    if size <= head_bytes.saturating_add(tail_bytes) || tail_bytes == 0 {
        let cap = if tail_bytes == 0 {
            size.min(head_bytes)
        } else {
            size
        };
        let mut buf = vec![0u8; cap];
        let n = file.read(&mut buf).ok()?;
        buf.truncate(n);
        return Some(HeadTailSlice {
            head: String::from_utf8_lossy(&buf).into_owned(),
            tail: String::new(),
            whole: n == size,
            mtime_ms,
            birthtime_ms,
        });
    }

    let mut head_buf = vec![0u8; head_bytes];
    let hn = file.read(&mut head_buf).ok()?;
    head_buf.truncate(hn);

    let tail_start = (size - tail_bytes) as u64;
    file.seek(SeekFrom::Start(tail_start)).ok()?;
    let mut tail_buf = vec![0u8; tail_bytes];
    let tn = file.read(&mut tail_buf).ok()?;
    tail_buf.truncate(tn);

    Some(HeadTailSlice {
        head: String::from_utf8_lossy(&head_buf).into_owned(),
        tail: String::from_utf8_lossy(&tail_buf).into_owned(),
        whole: false,
        mtime_ms,
        birthtime_ms,
    })
}

fn read_zstd_text(path: &Path, max_bytes: usize) -> Option<(String, Option<i64>, Option<i64>)> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut decoder = zstd::stream::read::Decoder::new(file).ok()?;
    let _ = decoder.window_log_max(24);
    let mut buf = Vec::new();
    decoder
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    Some((
        String::from_utf8_lossy(&buf).into_owned(),
        system_time_ms(meta.modified()),
        system_time_ms(meta.created()),
    ))
}

fn sanitize_snippet(raw: Option<&str>, max_chars: usize) -> Option<String> {
    let text = raw?;
    let collapsed = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        None
    } else {
        Some(slice_chars(&collapsed, max_chars))
    }
}

fn sanitize_preview_text(raw: Option<&str>) -> Option<String> {
    let text = raw?.trim();
    if text.is_empty() {
        return None;
    }
    let clean: String = text
        .chars()
        .filter(|&c| !c.is_control() || matches!(c, '\n' | '\t'))
        .take(MAX_PREVIEW_TEXT_CHARS)
        .collect();
    if clean.trim().is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn parse_timestamp_ms(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(n) = v.as_i64() {
        if n <= 0 {
            return None;
        }
        return Some(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f > 0.0
    {
        let n = f as i64;
        return Some(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    let s = v.as_str()?.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(n) = s.parse::<i64>() {
        return Some(if n < 10_000_000_000 { n * 1000 } else { n });
    }
    s.parse::<Timestamp>().ok().map(|ts| ts.as_millisecond())
}

pub fn to_iso_timestamp(ms: Option<i64>) -> Option<String> {
    let ms = ms?;
    Timestamp::from_millisecond(ms)
        .ok()
        .map(|ts| format!("{ts:.3}"))
}

fn extract_block_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    match v {
        Value::String(s) => s.clone(),
        Value::Array(arr) => {
            let mut parts = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    if !s.trim().is_empty() {
                        parts.push(s.to_owned());
                    }
                } else if let Some(obj) = item.as_object() {
                    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
                    if matches!(kind, "text" | "input_text" | "output_text" | "")
                        && let Some(t) = obj
                            .get("text")
                            .or_else(|| obj.get("content"))
                            .and_then(Value::as_str)
                        && !t.trim().is_empty()
                    {
                        parts.push(t.to_owned());
                    }
                }
            }
            parts.join("\n")
        }
        Value::Object(obj) => obj
            .get("text")
            .or_else(|| obj.get("content"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        _ => String::new(),
    }
}

fn non_empty_str<'a>(val: Option<&'a Value>) -> Option<&'a str> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// ============================================================================
// Disk session readers across harnesses
// ============================================================================

struct ParsedLine {
    session_id: Option<String>,
    cwd: Option<String>,
    title: Option<String>,
    model: Option<String>,
    role: Option<&'static str>,
    text: Option<String>,
    at: Option<i64>,
}

fn parse_claude_line(line: &str) -> Option<ParsedLine> {
    let val: Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    if obj.get("isSidechain").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let session_id = non_empty_str(obj.get("sessionId")).map(str::to_owned);
    let cwd = non_empty_str(obj.get("cwd")).map(str::to_owned);
    let at = parse_timestamp_ms(obj.get("timestamp"));
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "custom-title" || kind == "summary" {
        let title = non_empty_str(obj.get("customTitle"))
            .or_else(|| non_empty_str(obj.get("summary")))
            .map(str::to_owned);
        return Some(ParsedLine {
            session_id,
            cwd,
            title,
            model: None,
            role: None,
            text: None,
            at,
        });
    }
    if kind == "user"
        && obj.get("isMeta").and_then(Value::as_bool) != Some(true)
        && obj.get("isCompactSummary").and_then(Value::as_bool) != Some(true)
        && obj.get("toolUseResult").is_none()
    {
        let msg = obj.get("message").and_then(Value::as_object);
        let content = msg.and_then(|m| m.get("content"));
        let is_tool_result = content.and_then(Value::as_array).is_some_and(|arr| {
            arr.iter()
                .any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
        });
        if !is_tool_result {
            let text = extract_block_text(content).trim().to_owned();
            if !text.is_empty() {
                return Some(ParsedLine {
                    session_id,
                    cwd,
                    title: None,
                    model: None,
                    role: Some("user"),
                    text: Some(text),
                    at,
                });
            }
        }
    }
    if kind == "assistant"
        && let Some(msg) = obj.get("message").and_then(Value::as_object)
    {
        let text = extract_block_text(msg.get("content")).trim().to_owned();
        let model = non_empty_str(msg.get("model")).map(str::to_owned);
        return Some(ParsedLine {
            session_id,
            cwd,
            title: None,
            model,
            role: (!text.is_empty()).then_some("assistant"),
            text: (!text.is_empty()).then_some(text),
            at,
        });
    }
    Some(ParsedLine {
        session_id,
        cwd,
        title: None,
        model: None,
        role: None,
        text: None,
        at,
    })
}

fn parse_codex_line(line: &str) -> Option<ParsedLine> {
    let val: Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    let at = parse_timestamp_ms(obj.get("timestamp"));
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
    let payload = obj.get("payload").and_then(Value::as_object);
    if kind == "session_meta"
        && let Some(p) = payload
    {
        return Some(ParsedLine {
            session_id: non_empty_str(p.get("id")).map(str::to_owned),
            cwd: non_empty_str(p.get("cwd")).map(str::to_owned),
            title: None,
            model: non_empty_str(p.get("model")).map(str::to_owned),
            role: None,
            text: None,
            at,
        });
    }
    if kind == "turn_context"
        && let Some(p) = payload
    {
        return Some(ParsedLine {
            session_id: None,
            cwd: non_empty_str(p.get("cwd")).map(str::to_owned),
            title: None,
            model: non_empty_str(p.get("model")).map(str::to_owned),
            role: None,
            text: None,
            at,
        });
    }
    if kind == "response_item"
        && let Some(p) = payload
        && p.get("type").and_then(Value::as_str) == Some("message")
    {
        let role_str = p.get("role").and_then(Value::as_str).unwrap_or("");
        let role = match role_str {
            "user" => Some("user"),
            "assistant" => Some("assistant"),
            _ => None,
        };
        let text = extract_block_text(p.get("content")).trim().to_owned();
        if role.is_some() && !text.is_empty() {
            return Some(ParsedLine {
                session_id: None,
                cwd: None,
                title: None,
                model: None,
                role,
                text: Some(text),
                at,
            });
        }
    }
    if kind == "event_msg"
        && let Some(p) = payload
    {
        let ev_type = p.get("type").and_then(Value::as_str).unwrap_or("");
        if ev_type == "user_message"
            && let Some(msg) = non_empty_str(p.get("message"))
        {
            return Some(ParsedLine {
                session_id: None,
                cwd: None,
                title: None,
                model: None,
                role: Some("user"),
                text: Some(msg.to_owned()),
                at,
            });
        }
        if ev_type == "agent_message"
            && let Some(msg) = non_empty_str(p.get("message"))
        {
            return Some(ParsedLine {
                session_id: None,
                cwd: None,
                title: None,
                model: None,
                role: Some("assistant"),
                text: Some(msg.to_owned()),
                at,
            });
        }
    }
    None
}

fn parse_generic_jsonl_line(line: &str) -> Option<ParsedLine> {
    let val: Value = serde_json::from_str(line).ok()?;
    let obj = val.as_object()?;
    let at = parse_timestamp_ms(
        obj.get("timestamp")
            .or_else(|| obj.get("createdAt"))
            .or_else(|| obj.get("created_at"))
            .or_else(|| obj.get("time")),
    );
    let session_id = non_empty_str(obj.get("sessionId"))
        .or_else(|| non_empty_str(obj.get("session_id")))
        .or_else(|| {
            (obj.get("type").and_then(Value::as_str) == Some("session"))
                .then(|| non_empty_str(obj.get("id")))
                .flatten()
        })
        .map(str::to_owned);
    let data_obj = obj.get("data").and_then(Value::as_object);
    let msg_obj = obj.get("message").and_then(Value::as_object);
    let cwd = non_empty_str(obj.get("cwd"))
        .or_else(|| non_empty_str(obj.get("workingDirectory")))
        .or_else(|| non_empty_str(obj.get("workspace")))
        .or_else(|| non_empty_str(obj.get("directory")))
        .or_else(|| data_obj.and_then(|d| non_empty_str(d.get("cwd"))))
        .or_else(|| {
            data_obj
                .and_then(|d| d.get("context"))
                .and_then(Value::as_object)
                .and_then(|c| non_empty_str(c.get("cwd")))
        })
        .map(str::to_owned);
    let title = non_empty_str(obj.get("title"))
        .or_else(|| non_empty_str(obj.get("summary")))
        .or_else(|| non_empty_str(obj.get("name")))
        .map(str::to_owned);
    let model = non_empty_str(obj.get("model"))
        .or_else(|| non_empty_str(obj.get("modelId")))
        .or_else(|| msg_obj.and_then(|m| non_empty_str(m.get("model"))))
        .or_else(|| data_obj.and_then(|d| non_empty_str(d.get("selectedModel"))))
        .map(str::to_owned);

    let role_raw = non_empty_str(obj.get("role"))
        .or_else(|| msg_obj.and_then(|m| non_empty_str(m.get("role"))))
        .or_else(|| non_empty_str(obj.get("type")))
        .map(str::to_ascii_lowercase);
    match role_raw.as_deref() {
        Some("user" | "human" | "user/message" | "user.message") => {
            let text = extract_block_text(
                msg_obj
                    .and_then(|m| m.get("content"))
                    .or_else(|| data_obj.and_then(|d| d.get("content")))
                    .or_else(|| obj.get("content"))
                    .or_else(|| obj.get("text"))
                    .or_else(|| obj.get("prompt")),
            )
            .trim()
            .to_owned();
            Some(ParsedLine {
                session_id,
                cwd,
                title,
                model,
                role: (!text.is_empty()).then_some("user"),
                text: (!text.is_empty()).then_some(text),
                at,
            })
        }
        Some("assistant" | "model" | "gemini" | "assistant/message" | "assistant.message") => {
            let text = extract_block_text(
                msg_obj
                    .and_then(|m| m.get("content"))
                    .or_else(|| data_obj.and_then(|d| d.get("content")))
                    .or_else(|| obj.get("content"))
                    .or_else(|| obj.get("text"))
                    .or_else(|| obj.get("response")),
            )
            .trim()
            .to_owned();
            Some(ParsedLine {
                session_id,
                cwd,
                title,
                model,
                role: (!text.is_empty()).then_some("assistant"),
                text: (!text.is_empty()).then_some(text),
                at,
            })
        }
        _ => Some(ParsedLine {
            session_id,
            cwd,
            title,
            model,
            role: None,
            text: None,
            at,
        }),
    }
}

fn scan_jsonl_file(
    file: &Path,
    fallback_id: &str,
    fallback_cwd: Option<String>,
    is_windows: bool,
    parser: fn(&str) -> Option<ParsedLine>,
) -> Option<DiskSessionRecord> {
    let is_zst = file
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zst"));
    let (head_text, tail_text, whole, mtime_ms, birthtime_ms) = if is_zst {
        let (text, m, b) = read_zstd_text(file, 4 * 1024 * 1024)?;
        (text, String::new(), true, m, b)
    } else {
        let slice = read_head_tail(file, DEFAULT_HEAD_BYTES, DEFAULT_TAIL_BYTES)?;
        (
            slice.head,
            slice.tail,
            slice.whole,
            slice.mtime_ms,
            slice.birthtime_ms,
        )
    };

    let mut session_id = fallback_id.to_owned();
    let mut cwd = fallback_cwd;
    let mut title: Option<String> = None;
    let mut first_prompt: Option<String> = None;
    let mut model: Option<String> = None;
    let mut created_at_ms: Option<i64> = None;
    let mut updated_at_ms: Option<i64> = None;
    let mut msg_count = 0usize;

    for line in head_text.lines() {
        let Some(p) = parser(line) else {
            continue;
        };
        if let Some(id) = p.session_id {
            session_id = id;
        }
        if cwd.is_none()
            && let Some(c) = p.cwd
        {
            cwd = Some(c);
        }
        if let Some(t) = p.title {
            title = Some(t);
        }
        if let Some(m) = p.model {
            model = Some(m);
        }
        if let Some(at) = p.at {
            if created_at_ms.is_none() {
                created_at_ms = Some(at);
            }
            updated_at_ms = Some(updated_at_ms.map_or(at, |prev| prev.max(at)));
        }
        if p.role == Some("user") {
            msg_count += 1;
            if first_prompt.is_none()
                && let Some(ref txt) = p.text
            {
                first_prompt = sanitize_snippet(Some(txt), MAX_SNIPPET_CHARS);
            }
        } else if p.role == Some("assistant") {
            msg_count += 1;
        }
    }

    if !whole {
        for line in tail_text.lines().skip(1) {
            let Some(p) = parser(line) else {
                continue;
            };
            if cwd.is_none()
                && let Some(c) = p.cwd
            {
                cwd = Some(c);
            }
            if let Some(t) = p.title {
                title = Some(t);
            }
            if let Some(m) = p.model {
                model = Some(m);
            }
            if let Some(at) = p.at {
                updated_at_ms = Some(updated_at_ms.map_or(at, |prev| prev.max(at)));
            }
            if p.role.is_some() {
                msg_count += 1;
            }
        }
    }

    let normalized_cwd = cwd
        .map(|c| normalize_local_path(&c, is_windows))
        .filter(|s| !s.is_empty());
    let final_title = sanitize_snippet(
        title.as_deref().or(first_prompt.as_deref()),
        MAX_TITLE_CHARS,
    );

    Some(DiskSessionRecord {
        native_session_id: session_id,
        remote_session_id: None,
        title: final_title,
        first_prompt,
        created_at_ms: created_at_ms.or(birthtime_ms),
        updated_at_ms: updated_at_ms.or(mtime_ms),
        model,
        message_count: (msg_count > 0).then_some(msg_count),
        cwd: normalized_cwd,
        preferred_tier: "native",
        history_in_original_tool: false,
        cache: None,
        held: false,
        source_file: Some(file.to_path_buf()),
    })
}

fn collect_files_with_ext(root: &Path, ext: &str, max_depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    let mut visited = HashSet::new();
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= MAX_SCAN_FILES_PER_TARGET {
            break;
        }
        let real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !visited.insert(real) {
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            if out.len() >= MAX_SCAN_FILES_PER_TARGET {
                break;
            }
            let path = entry.path();
            let Ok(meta) = fs::metadata(&path) else {
                continue;
            };
            if meta.is_file() {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.ends_with(ext) {
                    out.push(path);
                }
            } else if meta.is_dir() && depth < max_depth {
                stack.push((path, depth + 1));
            }
        }
    }
    out
}

fn list_zcode_sessions(config_dir: &str, is_windows: bool) -> Vec<DiskSessionRecord> {
    let base = Path::new(config_dir);
    let zcode_dir = if base
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case(".zcode"))
    {
        base.to_path_buf()
    } else {
        base.join(".zcode")
    };

    let mut by_id: HashMap<String, DiskSessionRecord> = HashMap::new();

    // 1. Read `.zcode/v2/acp-lazy-sessions.json`
    let lazy_path = zcode_dir.join("v2").join("acp-lazy-sessions.json");
    if let Ok(Some(bytes)) = read_checked_file(&lazy_path, MAX_JSON_READ_BYTES)
        && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
    {
        let mut items: Vec<(Option<String>, &Value)> = Vec::new();
        match &val {
            Value::Array(arr) => {
                for v in arr {
                    items.push((None, v));
                }
            }
            Value::Object(obj) => {
                if let Some(arr) = obj.get("sessions").and_then(Value::as_array) {
                    for v in arr {
                        items.push((None, v));
                    }
                } else if let Some(map) = obj.get("sessions").and_then(Value::as_object) {
                    for (k, v) in map {
                        items.push((Some(k.clone()), v));
                    }
                } else {
                    for (k, v) in obj {
                        items.push((Some(k.clone()), v));
                    }
                }
            }
            _ => {}
        }
        for (fallback_key, raw) in items {
            let Some(obj) = raw.as_object() else {
                continue;
            };
            let zcode_sid = non_empty_str(obj.get("zcodeSid"))
                .or_else(|| non_empty_str(obj.get("zcode_sid")))
                .or_else(|| non_empty_str(obj.get("remoteSessionId")))
                .map(str::to_owned);
            let local_id = non_empty_str(obj.get("sessionId"))
                .or_else(|| non_empty_str(obj.get("session_id")))
                .or_else(|| non_empty_str(obj.get("id")))
                .map(str::to_owned)
                .or(fallback_key)
                .or_else(|| zcode_sid.clone());
            let Some(local_id) = local_id else {
                continue;
            };
            let remote_id = zcode_sid.unwrap_or_else(|| local_id.clone());
            let cwd = non_empty_str(obj.get("cwd"))
                .or_else(|| non_empty_str(obj.get("workingDirectory")))
                .or_else(|| non_empty_str(obj.get("directory")))
                .or_else(|| non_empty_str(obj.get("projectPath")))
                .map(|c| normalize_local_path(c, is_windows));
            let title = sanitize_snippet(
                non_empty_str(obj.get("title"))
                    .or_else(|| non_empty_str(obj.get("summary")))
                    .or_else(|| non_empty_str(obj.get("firstPrompt"))),
                MAX_TITLE_CHARS,
            );
            let first_prompt = sanitize_snippet(
                non_empty_str(obj.get("firstPrompt")).or_else(|| non_empty_str(obj.get("prompt"))),
                MAX_SNIPPET_CHARS,
            );
            let created_at_ms = parse_timestamp_ms(
                obj.get("createdAt")
                    .or_else(|| obj.get("created_at"))
                    .or_else(|| obj.get("time_created")),
            );
            let updated_at_ms = parse_timestamp_ms(
                obj.get("updatedAt")
                    .or_else(|| obj.get("updated_at"))
                    .or_else(|| obj.get("lastUsedAt")),
            )
            .or(created_at_ms);
            let model = non_empty_str(obj.get("modelChoice"))
                .or_else(|| non_empty_str(obj.get("modelId")))
                .or_else(|| non_empty_str(obj.get("model")))
                .map(str::to_owned);
            let message_count = obj
                .get("messageCount")
                .or_else(|| obj.get("message_count"))
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            by_id.insert(
                local_id.clone(),
                DiskSessionRecord {
                    native_session_id: local_id,
                    remote_session_id: Some(remote_id),
                    title,
                    first_prompt,
                    created_at_ms,
                    updated_at_ms,
                    model,
                    message_count,
                    cwd,
                    preferred_tier: "resumable",
                    history_in_original_tool: true,
                    cache: None,
                    held: false,
                    source_file: Some(lazy_path.clone()),
                },
            );
        }
    }

    // 2. Read `.zcode/cli/db/db.sqlite` strictly read-only (no WAL/SHM sidecars).
    let db_path = zcode_dir.join("cli").join("db").join("db.sqlite");
    let _ = sqlite::with_readonly_sqlite(&db_path, is_windows, |conn| {
        let tables = sqlite::sqlite_tables(conn);
        let session_table = ["session", "sessions", "conversation", "conversations"]
            .iter()
            .copied()
            .find(|t| tables.contains(*t));
        if let Some(tbl) = session_table {
            let mut cols: HashMap<String, String> = HashMap::new();
            if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info(\"{tbl}\")"))
                && let Ok(mut rows) = stmt.query([])
            {
                while let Ok(Some(row)) = rows.next() {
                    if let Ok(name) = row.get::<_, String>(1) {
                        cols.insert(name.to_ascii_lowercase(), name);
                    }
                }
            }
            let id_col = ["id", "session_id", "sessionid"]
                .iter()
                .find_map(|c| cols.get(*c).cloned());
            if let Some(id_c) = id_col {
                let cwd_c = ["directory", "cwd", "working_directory", "workspace"]
                    .iter()
                    .find_map(|c| cols.get(*c).cloned());
                let title_c = ["title", "summary", "name"]
                    .iter()
                    .find_map(|c| cols.get(*c).cloned());
                let created_c = ["time_created", "created_at", "createdat"]
                    .iter()
                    .find_map(|c| cols.get(*c).cloned());
                let updated_c = ["time_updated", "updated_at", "updatedat"]
                    .iter()
                    .find_map(|c| cols.get(*c).cloned());
                let sql = format!(
                    "SELECT \"{id_c}\", {}, {}, {}, {} FROM \"{tbl}\" LIMIT 1000",
                    cwd_c
                        .as_deref()
                        .map_or("NULL".to_owned(), |c| format!("\"{c}\"")),
                    title_c
                        .as_deref()
                        .map_or("NULL".to_owned(), |c| format!("\"{c}\"")),
                    created_c
                        .as_deref()
                        .map_or("NULL".to_owned(), |c| format!("\"{c}\"")),
                    updated_c
                        .as_deref()
                        .map_or("NULL".to_owned(), |c| format!("\"{c}\"")),
                );
                if let Ok(mut stmt) = conn.prepare(&sql)
                    && let Ok(mut rows) = stmt.query([])
                {
                    while let Ok(Some(row)) = rows.next() {
                        let Ok(id) = row.get::<_, String>(0) else {
                            continue;
                        };
                        if id.trim().is_empty() {
                            continue;
                        }
                        let cwd: Option<String> = row
                            .get::<_, Option<String>>(1)
                            .ok()
                            .flatten()
                            .map(|c| normalize_local_path(&c, is_windows))
                            .filter(|s| !s.is_empty());
                        let title = sanitize_snippet(
                            row.get::<_, Option<String>>(2).ok().flatten().as_deref(),
                            MAX_TITLE_CHARS,
                        );
                        let created = row.get::<_, Option<i64>>(3).ok().flatten();
                        let updated = row.get::<_, Option<i64>>(4).ok().flatten().or(created);
                        by_id
                            .entry(id.clone())
                            .or_insert_with(|| DiskSessionRecord {
                                native_session_id: id.clone(),
                                remote_session_id: Some(id),
                                title,
                                first_prompt: None,
                                created_at_ms: created,
                                updated_at_ms: updated,
                                model: None,
                                message_count: None,
                                cwd,
                                preferred_tier: "resumable",
                                history_in_original_tool: true,
                                cache: None,
                                held: false,
                                source_file: Some(db_path.clone()),
                            });
                    }
                }
            }
        }
        Ok(())
    });

    by_id.into_values().collect()
}

fn list_opencode_sessions(config_dir: &str, is_windows: bool) -> Vec<DiskSessionRecord> {
    let mut out = Vec::new();
    let db_path = Path::new(config_dir).join("opencode.db");
    let _ = sqlite::with_readonly_sqlite(&db_path, is_windows, |conn| {
        let tables = sqlite::sqlite_tables(conn);
        let session_table = if tables.contains("session_v2") {
            "session_v2"
        } else if tables.contains("session") {
            "session"
        } else {
            return Ok(());
        };
        let mut has_parent = false;
        if let Ok(mut stmt) = conn.prepare(&format!("PRAGMA table_info(\"{session_table}\")"))
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                if row
                    .get::<_, String>(1)
                    .ok()
                    .is_some_and(|c| c.eq_ignore_ascii_case("parent_id"))
                {
                    has_parent = true;
                    break;
                }
            }
        }
        let where_clause = if has_parent {
            " WHERE parent_id IS NULL OR parent_id = ''"
        } else {
            ""
        };
        let sql = format!(
            "SELECT id, directory, title, time_created, time_updated FROM \"{session_table}\"{where_clause} ORDER BY time_updated DESC LIMIT 1000"
        );
        if let Ok(mut stmt) = conn.prepare(&sql)
            && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                let Ok(id) = row.get::<_, String>(0) else {
                    continue;
                };
                let cwd = row
                    .get::<_, Option<String>>(1)
                    .ok()
                    .flatten()
                    .map(|c| normalize_local_path(&c, is_windows))
                    .filter(|s| !s.is_empty());
                let title = sanitize_snippet(
                    row.get::<_, Option<String>>(2).ok().flatten().as_deref(),
                    MAX_TITLE_CHARS,
                );
                let created = row.get::<_, Option<i64>>(3).ok().flatten();
                let updated = row.get::<_, Option<i64>>(4).ok().flatten().or(created);
                out.push(DiskSessionRecord {
                    native_session_id: id,
                    remote_session_id: None,
                    title,
                    first_prompt: None,
                    created_at_ms: created,
                    updated_at_ms: updated,
                    model: None,
                    message_count: None,
                    cwd,
                    preferred_tier: "native",
                    history_in_original_tool: false,
                    cache: None,
                    held: false,
                    source_file: Some(db_path.clone()),
                });
            }
        }
        Ok(())
    });
    out
}

fn list_gemini_sessions(config_dir: &str, is_windows: bool) -> Vec<DiskSessionRecord> {
    let mut out = Vec::new();
    let tmp_dir = Path::new(config_dir).join("tmp");
    let Ok(projects) = fs::read_dir(&tmp_dir) else {
        return out;
    };
    for proj in projects.flatten() {
        let proj_dir = proj.path();
        if !proj_dir.is_dir() {
            continue;
        }
        let project_root = fs::read_to_string(proj_dir.join(".project_root"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let chats_dir = proj_dir.join("chats");
        let Ok(entries) = fs::read_dir(&chats_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("session-") {
                continue;
            }
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let fallback_id = name
                .trim_start_matches("session-")
                .trim_end_matches(".jsonl")
                .trim_end_matches(".json")
                .to_owned();
            if name.ends_with(".jsonl") {
                if let Some(rec) = scan_jsonl_file(
                    &path,
                    &fallback_id,
                    project_root.clone(),
                    is_windows,
                    parse_generic_jsonl_line,
                ) {
                    out.push(rec);
                }
            } else if name.ends_with(".json")
                && let Ok(Some(bytes)) = read_checked_file(&path, MAX_JSON_READ_BYTES)
                && let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&bytes)
            {
                let session_id = non_empty_str(obj.get("sessionId"))
                    .map(str::to_owned)
                    .unwrap_or(fallback_id);
                let msgs = obj
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let mut first_prompt = None;
                let mut model = None;
                for m in msgs {
                    let Some(mobj) = m.as_object() else {
                        continue;
                    };
                    if first_prompt.is_none()
                        && mobj
                            .get("type")
                            .and_then(Value::as_str)
                            .is_some_and(|t| t.eq_ignore_ascii_case("user"))
                    {
                        let txt = extract_block_text(mobj.get("content"));
                        first_prompt = sanitize_snippet(Some(&txt), MAX_SNIPPET_CHARS);
                    }
                    if let Some(mm) = non_empty_str(mobj.get("model")) {
                        model = Some(mm.to_owned());
                    }
                }
                let meta = fs::metadata(&path).ok();
                out.push(DiskSessionRecord {
                    native_session_id: session_id,
                    remote_session_id: None,
                    title: sanitize_snippet(
                        non_empty_str(obj.get("title")).or(first_prompt.as_deref()),
                        MAX_TITLE_CHARS,
                    ),
                    first_prompt,
                    created_at_ms: parse_timestamp_ms(obj.get("startTime"))
                        .or_else(|| meta.as_ref().and_then(|m| system_time_ms(m.created()))),
                    updated_at_ms: parse_timestamp_ms(obj.get("lastUpdated"))
                        .or_else(|| meta.as_ref().and_then(|m| system_time_ms(m.modified()))),
                    model,
                    message_count: Some(msgs.len()),
                    cwd: project_root
                        .as_deref()
                        .map(|c| normalize_local_path(c, is_windows)),
                    preferred_tier: "native",
                    history_in_original_tool: false,
                    cache: None,
                    held: false,
                    source_file: Some(path),
                });
            }
        }
    }
    out
}

fn list_cline_sessions(config_dir: &str, env: &DetectEnv) -> Vec<DiskSessionRecord> {
    let mut roots = Vec::new();
    if let Some(explicit) = env.get("CLINE_SESSION_DATA_DIR") {
        roots.push(PathBuf::from(resolve_against_home(
            &env.home_dir,
            explicit,
            env.is_windows,
        )));
    }
    let data_dir = env
        .get("CLINE_DATA_DIR")
        .map(|d| PathBuf::from(resolve_against_home(&env.home_dir, d, env.is_windows)))
        .unwrap_or_else(|| Path::new(config_dir).join("data"));
    roots.push(data_dir.join("sessions"));
    roots.push(data_dir.join("tasks"));

    let mut out = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let session_id = entry.file_name().to_string_lossy().into_owned();
            let mut cwd = None;
            let mut title = None;
            let mut model = None;
            let mut created_at_ms = None;
            let mut updated_at_ms = None;

            for meta_name in ["metadata.json", "session.json", "task_metadata.json"] {
                let p = dir.join(meta_name);
                if let Ok(Some(bytes)) = read_checked_file(&p, MAX_JSON_READ_BYTES)
                    && let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&bytes)
                {
                    if cwd.is_none() {
                        cwd = non_empty_str(obj.get("cwd"))
                            .or_else(|| non_empty_str(obj.get("workingDirectory")))
                            .or_else(|| non_empty_str(obj.get("workspace")))
                            .or_else(|| non_empty_str(obj.get("projectPath")))
                            .map(|c| normalize_local_path(c, env.is_windows));
                    }
                    if title.is_none() {
                        title = non_empty_str(obj.get("title"))
                            .or_else(|| non_empty_str(obj.get("task")))
                            .map(str::to_owned);
                    }
                    if model.is_none() {
                        model = non_empty_str(obj.get("model"))
                            .or_else(|| non_empty_str(obj.get("modelId")))
                            .map(str::to_owned);
                    }
                    created_at_ms =
                        created_at_ms.or_else(|| parse_timestamp_ms(obj.get("createdAt")));
                    updated_at_ms =
                        updated_at_ms.or_else(|| parse_timestamp_ms(obj.get("updatedAt")));
                }
            }

            let msg_file = [
                dir.join(format!("{session_id}.messages.json")),
                dir.join("api_conversation_history.json"),
                dir.join("messages.json"),
            ]
            .into_iter()
            .find(|p| p.is_file());

            let mut first_prompt = None;
            let mut message_count = None;
            if let Some(ref mf) = msg_file
                && let Ok(Some(bytes)) = read_checked_file(mf, MAX_JSON_READ_BYTES)
                && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
            {
                let list = val
                    .as_array()
                    .or_else(|| val.get("messages").and_then(Value::as_array))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                message_count = Some(list.len());
                for m in list {
                    let Some(mobj) = m.as_object() else {
                        continue;
                    };
                    if first_prompt.is_none()
                        && mobj.get("role").and_then(Value::as_str) == Some("user")
                    {
                        let txt =
                            extract_block_text(mobj.get("content").or_else(|| mobj.get("text")));
                        first_prompt = sanitize_snippet(Some(&txt), MAX_SNIPPET_CHARS);
                    }
                }
                if let Ok(meta) = fs::metadata(mf) {
                    updated_at_ms = updated_at_ms.or_else(|| system_time_ms(meta.modified()));
                    created_at_ms = created_at_ms.or_else(|| system_time_ms(meta.created()));
                }
            } else if cwd.is_none() && title.is_none() && updated_at_ms.is_none() {
                continue;
            }

            out.push(DiskSessionRecord {
                native_session_id: session_id,
                remote_session_id: None,
                title: sanitize_snippet(
                    title.as_deref().or(first_prompt.as_deref()),
                    MAX_TITLE_CHARS,
                ),
                first_prompt,
                created_at_ms,
                updated_at_ms: updated_at_ms.or(created_at_ms),
                model,
                message_count,
                cwd,
                preferred_tier: "native",
                history_in_original_tool: false,
                cache: None,
                held: false,
                source_file: msg_file,
            });
        }
    }
    out
}

fn list_disk_sessions_for_target(
    harness_id: &str,
    config_dir: &str,
    env: &DetectEnv,
    now_ms: i64,
    own_pids: Option<&HashSet<u32>>,
) -> Vec<DiskSessionRecord> {
    let is_win = env.is_windows;
    let base = Path::new(config_dir);
    if !base.is_dir() && harness_id != "zcode" && harness_id != "antigravity" {
        return Vec::new();
    }
    match harness_id {
        "claude-code" => {
            let files = collect_files_with_ext(&base.join("projects"), ".jsonl", 2);
            files
                .iter()
                .filter_map(|f| {
                    let stem = f.file_stem()?.to_string_lossy().into_owned();
                    let mut rec = scan_jsonl_file(f, &stem, None, is_win, parse_claude_line)?;
                    if rec
                        .updated_at_ms
                        .is_some_and(|u| now_ms.saturating_sub(u) < outside::CLAUDE_HOT_WINDOW_MS)
                    {
                        if let Some(last) = outside::read_last_request(f) {
                            rec.cache = Some(outside::cache_value_of(&last));
                            if last.model.is_some() {
                                rec.model = last.model;
                            }
                        }
                        rec.held = outside::find_claude_holder(
                            config_dir,
                            &rec.native_session_id,
                            env,
                            own_pids,
                        )
                        .is_some();
                    }
                    Some(rec)
                })
                .collect()
        }
        "codex" => {
            let mut files = collect_files_with_ext(&base.join("sessions"), ".jsonl", 5);
            files.extend(collect_files_with_ext(
                &base.join("sessions"),
                ".jsonl.zst",
                5,
            ));
            files.extend(collect_files_with_ext(
                &base.join("archived_sessions"),
                ".jsonl",
                3,
            ));
            files.extend(collect_files_with_ext(
                &base.join("archived_sessions"),
                ".jsonl.zst",
                3,
            ));
            files
                .iter()
                .filter_map(|f| {
                    let name = f.file_name()?.to_string_lossy();
                    let stem = name
                        .trim_end_matches(".zst")
                        .trim_end_matches(".jsonl")
                        .to_owned();
                    scan_jsonl_file(f, &stem, None, is_win, parse_codex_line)
                })
                .collect()
        }
        "opencode" => list_opencode_sessions(config_dir, is_win),
        "zcode" => list_zcode_sessions(config_dir, is_win),
        "gemini" => list_gemini_sessions(config_dir, is_win),
        "cline" => list_cline_sessions(config_dir, env),
        "cursor" => cursor::list_cursor_sessions(config_dir, is_win),
        "antigravity" => antigravity::list_agy_sessions(config_dir, is_win),
        "copilot" => {
            let state_dir = base.join("session-state");
            let Ok(rd) = fs::read_dir(&state_dir) else {
                return Vec::new();
            };
            let mut out = Vec::new();
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name == ".session-operation-locks" {
                    continue;
                }
                let ev = entry.path().join("events.jsonl");
                if ev.is_file()
                    && let Some(rec) =
                        scan_jsonl_file(&ev, &name, None, is_win, parse_generic_jsonl_line)
                {
                    out.push(rec);
                }
            }
            out
        }
        "pi" | "omp" | "deepseek" | "kimi" | "minimax" | "grok" | "qoder" | "qoder-cn" => {
            let root = if base.join("sessions").is_dir() {
                base.join("sessions")
            } else {
                base.to_path_buf()
            };
            let files = collect_files_with_ext(&root, ".jsonl", 4);
            files
                .iter()
                .filter_map(|f| {
                    let stem = f.file_stem()?.to_string_lossy().into_owned();
                    scan_jsonl_file(f, &stem, None, is_win, parse_generic_jsonl_line)
                })
                .collect()
        }
        "codebuddy" => {
            let files = collect_files_with_ext(&base.join("projects"), ".jsonl", 3);
            files
                .iter()
                .filter_map(|f| {
                    let stem = f.file_stem()?.to_string_lossy().into_owned();
                    scan_jsonl_file(f, &stem, None, is_win, parse_generic_jsonl_line)
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

struct ExtractedTurns {
    turns: Vec<ReplicaTurn>,
    first_prompt_override: Option<String>,
}

fn extract_turns_detailed(
    harness_id: &str,
    config_dir: Option<&str>,
    native_session_id: &str,
    source_file_hint: Option<&Path>,
    env: &DetectEnv,
) -> ExtractedTurns {
    let is_win = env.is_windows;
    let empty = ExtractedTurns {
        turns: Vec::new(),
        first_prompt_override: None,
    };

    let target_file = source_file_hint.map(Path::to_path_buf).or_else(|| {
        let dir = config_dir
            .map(str::to_owned)
            .unwrap_or_else(|| primary_config_dir_for(harness_id, env, None));
        if harness_id == "antigravity"
            && let Some(found) = antigravity::find_agy_transcript(&dir, native_session_id, is_win)
        {
            return Some(found);
        }
        if harness_id == "claude-code"
            && let Some(found) = outside::find_claude_transcript(&dir, None, native_session_id)
        {
            return Some(found);
        }
        let records =
            list_disk_sessions_for_target(harness_id, &dir, env, current_time_ms() as i64, None);
        records
            .into_iter()
            .find(|r| {
                r.native_session_id == native_session_id
                    || r.remote_session_id.as_deref() == Some(native_session_id)
            })
            .and_then(|r| r.source_file)
    });

    let Some(file) = target_file else {
        return empty;
    };
    if !file.is_file() {
        return empty;
    }

    let name_lower = file.to_string_lossy().to_ascii_lowercase();
    if name_lower.ends_with(".db") {
        if harness_id == "cursor" {
            let res = cursor::read_cursor_store_turns(&file, is_win);
            return ExtractedTurns {
                turns: res.turns,
                first_prompt_override: res.first_prompt,
            };
        }
        return empty;
    }

    let parser: fn(&str) -> Option<ParsedLine> = match harness_id {
        "claude-code" => parse_claude_line,
        "codex" => parse_codex_line,
        "cursor" => cursor::parse_cursor_jsonl_line,
        "antigravity" => antigravity::parse_agy_line,
        _ => parse_generic_jsonl_line,
    };

    if name_lower.ends_with(".jsonl") || name_lower.ends_with(".jsonl.zst") {
        let mut head_first_user: Option<String> = None;
        let mut truncated_head = false;
        let text = if name_lower.ends_with(".zst") {
            let Some((t, _, _)) = read_zstd_text(&file, 8 * 1024 * 1024) else {
                return empty;
            };
            t
        } else {
            match read_checked_file(&file, 8 * 1024 * 1024) {
                Ok(Some(bytes)) => String::from_utf8_lossy(&bytes).into_owned(),
                _ => {
                    // Large transcript (> 8 MiB): read bounded head for firstPrompt + 4 MiB tail for newest turns.
                    let Some(slice) = read_head_tail(&file, DEFAULT_HEAD_BYTES, 4 * 1024 * 1024)
                    else {
                        return empty;
                    };
                    if !slice.whole {
                        truncated_head = true;
                        for line in slice.head.lines() {
                            if let Some(p) = parser(line)
                                && p.role == Some("user")
                                && let Some(txt) = p.text
                                && !txt.trim().is_empty()
                            {
                                head_first_user = Some(txt);
                                break;
                            }
                        }
                        slice.tail
                    } else {
                        slice.head
                    }
                }
            }
        };

        let mut all_turns = Vec::new();
        let line_iter = if truncated_head {
            text.lines().skip(1)
        } else {
            text.lines().skip(0)
        };
        for line in line_iter {
            let Some(p) = parser(line) else {
                continue;
            };
            if let (Some(role), Some(txt)) = (p.role, p.text)
                && !txt.trim().is_empty()
            {
                all_turns.push(ReplicaTurn {
                    role: role.to_owned(),
                    text: txt,
                    at: p.at,
                    older_omitted: false,
                });
            }
        }
        let first_user_before = head_first_user.or_else(|| {
            all_turns
                .iter()
                .find(|t| t.role == "user")
                .map(|t| t.text.clone())
        });
        let mut turns = trim_replica_turns(all_turns);
        if truncated_head && let Some(first) = turns.first_mut() {
            first.older_omitted = true;
        }
        let first_prompt_override = turns
            .first()
            .is_some_and(|t| t.older_omitted)
            .then_some(first_user_before)
            .flatten();
        return ExtractedTurns {
            turns,
            first_prompt_override,
        };
    }

    if name_lower.ends_with(".json")
        && let Ok(Some(bytes)) = read_checked_file(&file, MAX_JSON_READ_BYTES)
        && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
    {
        let list = val
            .as_array()
            .or_else(|| val.get("messages").and_then(Value::as_array))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut turns = Vec::new();
        for item in list {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let role_raw = non_empty_str(obj.get("role"))
                .or_else(|| non_empty_str(obj.get("type")))
                .map(str::to_ascii_lowercase);
            let role = match role_raw.as_deref() {
                Some("user") => "user",
                Some("assistant" | "gemini" | "model") => "assistant",
                _ => continue,
            };
            let text = extract_block_text(obj.get("content").or_else(|| obj.get("text")))
                .trim()
                .to_owned();
            if text.is_empty() {
                continue;
            }
            let at = parse_timestamp_ms(
                obj.get("timestamp")
                    .or_else(|| obj.get("ts"))
                    .or_else(|| obj.get("createdAt")),
            );
            turns.push(ReplicaTurn {
                role: role.to_owned(),
                text,
                at,
                older_omitted: false,
            });
        }
        let first_user_before = turns
            .iter()
            .find(|t| t.role == "user")
            .map(|t| t.text.clone());
        let trimmed = trim_replica_turns(turns);
        let first_prompt_override = trimmed
            .first()
            .is_some_and(|t| t.older_omitted)
            .then_some(first_user_before)
            .flatten();
        return ExtractedTurns {
            turns: trimmed,
            first_prompt_override,
        };
    }

    empty
}

pub fn extract_turns_from_disk(
    harness_id: &str,
    config_dir: Option<&str>,
    native_session_id: &str,
    source_file_hint: Option<&Path>,
    env: &DetectEnv,
) -> Vec<ReplicaTurn> {
    extract_turns_detailed(
        harness_id,
        config_dir,
        native_session_id,
        source_file_hint,
        env,
    )
    .turns
}

fn trim_replica_turns(mut turns: Vec<ReplicaTurn>) -> Vec<ReplicaTurn> {
    let mut omitted = false;
    if turns.len() > MAX_REPLICA_TURNS {
        let drop_count = turns.len() - MAX_REPLICA_TURNS;
        turns.drain(..drop_count);
        omitted = true;
    }
    let mut total_chars = 0usize;
    let mut kept_rev = Vec::with_capacity(turns.len());
    for turn in turns.into_iter().rev() {
        let len = turn.text.chars().count();
        if total_chars + len > MAX_REPLICA_TEXT_CHARS && !kept_rev.is_empty() {
            omitted = true;
            break;
        }
        total_chars += len;
        kept_rev.push(turn);
    }
    kept_rev.reverse();
    if omitted && let Some(first) = kept_rev.first_mut() {
        first.older_omitted = true;
    }
    kept_rev
}

// ============================================================================
// Profile index readers & writers (preserving all existing data atomically)
// ============================================================================

pub fn read_projects_index(profile: &Path) -> Result<Value, &'static str> {
    check_profile_dir(profile)?;
    let file = profile.join("state").join("projects.json");
    match read_checked_file(&file, MAX_PROJECTS_JSON_BYTES) {
        Ok(Some(bytes)) => {
            let val: Value = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            if val.get("version").and_then(Value::as_u64) != Some(1)
                || !val.get("projects").is_some_and(Value::is_array)
            {
                return Err("request_failed");
            }
            Ok(val)
        }
        Ok(None) => Ok(json!({ "version": 1, "projects": [] })),
        Err(_) => Err("request_failed"),
    }
}

pub fn save_projects_index(profile: &Path, value: &Value) -> Result<(), &'static str> {
    let state_dir = profile.join("state");
    ensure_private_dir(profile, &state_dir)?;
    let bytes = serde_json::to_vec(value).map_err(|_| "request_failed")?;
    if bytes.len() as u64 > MAX_PROJECTS_JSON_BYTES {
        return Err("request_failed");
    }
    write_file_atomic(&state_dir.join("projects.json"), &bytes)
}

pub fn list_active_projects(profile: &Path) -> Vec<(String, String)> {
    let Ok(index) = read_projects_index(profile) else {
        return Vec::new();
    };
    index
        .get("projects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| row.get("archivedAt").is_none_or(Value::is_null))
        .filter_map(|row| {
            let path = row.get("path")?.as_str()?;
            if !Path::new(path).is_dir() {
                return None;
            }
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| path_basename(path));
            Some((path.to_owned(), name))
        })
        .collect()
}

pub fn add_project_to_index(
    profile: &Path,
    folder_path: &str,
    now_ms: u64,
    is_windows: bool,
) -> Result<(String, bool), &'static str> {
    let resolved = fs::canonicalize(folder_path).map_err(|_| "project_unavailable")?;
    if !resolved.is_dir() {
        return Err("project_unavailable");
    }
    let clean_path = normalize_local_path(&resolved.to_string_lossy(), is_windows);
    let target_key = path_key(&clean_path, is_windows);

    let mut index = read_projects_index(profile)?;
    let rows = index
        .get_mut("projects")
        .and_then(Value::as_array_mut)
        .ok_or("request_failed")?;

    if let Some(existing) = rows.iter_mut().find(|r| {
        r.get("path")
            .and_then(Value::as_str)
            .is_some_and(|p| path_key(p, is_windows) == target_key)
    }) {
        let existing_path = existing
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or(&clean_path)
            .to_owned();
        if existing.get("archivedAt").is_some_and(|v| !v.is_null()) {
            if let Some(obj) = existing.as_object_mut() {
                obj.remove("archivedAt");
                obj.insert("lastOpenedAt".to_owned(), json!(now_ms));
            }
            save_projects_index(profile, &index)?;
            return Ok((existing_path, true));
        }
        return Ok((existing_path, false));
    }

    let next_order = rows
        .iter()
        .filter_map(|r| r.get("order").and_then(Value::as_u64))
        .max()
        .map(|m| m.saturating_add(1));
    let mut row = json!({
        "path": clean_path,
        "name": path_basename(&clean_path),
        "addedAt": now_ms,
        "lastOpenedAt": now_ms,
    });
    if let Some(order) = next_order {
        row["order"] = json!(order);
    }
    rows.push(row);
    save_projects_index(profile, &index)?;
    Ok((clean_path, true))
}

pub fn read_sessions_index(profile: &Path) -> Result<Value, &'static str> {
    check_profile_dir(profile)?;
    let file = profile.join("state").join("sessions.json");
    match read_checked_file(&file, MAX_SESSIONS_JSON_BYTES) {
        Ok(Some(bytes)) => {
            let val: Value = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            if val.get("version").and_then(Value::as_u64) != Some(1)
                || !val.get("sessions").is_some_and(Value::is_array)
            {
                return Err("request_failed");
            }
            Ok(val)
        }
        Ok(None) => Ok(json!({ "version": 1, "sessions": [] })),
        Err(_) => Err("request_failed"),
    }
}

pub fn save_sessions_index(profile: &Path, value: &Value) -> Result<(), &'static str> {
    let state_dir = profile.join("state");
    ensure_private_dir(profile, &state_dir)?;
    let bytes = serde_json::to_vec(value).map_err(|_| "request_failed")?;
    if bytes.len() as u64 > MAX_SESSIONS_JSON_BYTES {
        return Err("request_failed");
    }
    write_file_atomic(&state_dir.join("sessions.json"), &bytes)
}

#[allow(clippy::too_many_arguments)]
fn find_imported_session_in_index_with_default(
    sessions_index: &Value,
    harness_id: &str,
    owner_agent_id: Option<&str>,
    canonical_config_dir: &str,
    native_session_id: &str,
    remote_session_id: Option<&str>,
    target_agent_id: Option<&str>,
    default_dir_key: Option<&str>,
    is_windows: bool,
) -> Option<(String, String)> {
    let sessions = sessions_index.get("sessions")?.as_array()?;
    let dir_key = canonical_config_dir_key(Some(canonical_config_dir), is_windows);
    let owner = owner_agent_id.or(if dir_key.is_empty() {
        Some(harness_id)
    } else {
        None
    });

    let matches_id = |id: &str| -> bool {
        !id.is_empty() && (id == native_session_id || remote_session_id.is_some_and(|r| r == id))
    };

    for row in sessions {
        let Some(rec) = row.as_object() else {
            continue;
        };
        let Some(sid) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(row_agent) = rec.get("agentId").and_then(Value::as_str) else {
            continue;
        };
        if let Some(target) = target_agent_id
            && row_agent != target
        {
            continue;
        }
        let project_path = rec
            .get("projectPath")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();

        // Direct or earlier agent match
        let row_acp = rec
            .get("acpSessionId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut holders_count = 0usize;
        let mut owner_match = false;
        if matches_id(row_acp) && harness_of(row_agent) == harness_id {
            holders_count += 1;
            if owner == Some(row_agent) {
                owner_match = true;
            }
        }
        if let Some(earlier) = rec.get("earlier").and_then(Value::as_array) {
            for item in earlier {
                let ea = item.get("agentId").and_then(Value::as_str).unwrap_or("");
                let eacp = item
                    .get("acpSessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if matches_id(eacp) && harness_of(ea) == harness_id {
                    holders_count += 1;
                    if owner == Some(ea) {
                        owner_match = true;
                    }
                }
            }
        }
        if owner_match {
            return Some((sid.to_owned(), project_path));
        }

        // importInfo match (excluding forks)
        if let Some(info) = rec.get("importInfo").and_then(Value::as_object) {
            if info.get("forked").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if info.get("sourceHarness").and_then(Value::as_str) != Some(harness_id) {
                continue;
            }
            let src_id = info
                .get("sourceSessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !matches_id(src_id) {
                continue;
            }
            let stored_key = canonical_config_dir_key(
                info.get("sourceConfigDir").and_then(Value::as_str),
                is_windows,
            );
            if !stored_key.is_empty() && !dir_key.is_empty() {
                if stored_key == dir_key {
                    return Some((sid.to_owned(), project_path));
                }
                continue;
            }
            if owner == Some(harness_id) {
                if stored_key.is_empty() {
                    if holders_count == 0 {
                        return Some((sid.to_owned(), project_path));
                    }
                } else if default_dir_key == Some(stored_key.as_str()) {
                    return Some((sid.to_owned(), project_path));
                }
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub fn find_imported_session_in_index(
    sessions_index: &Value,
    harness_id: &str,
    owner_agent_id: Option<&str>,
    canonical_config_dir: &str,
    native_session_id: &str,
    remote_session_id: Option<&str>,
    target_agent_id: Option<&str>,
    is_windows: bool,
) -> Option<(String, String)> {
    find_imported_session_in_index_with_default(
        sessions_index,
        harness_id,
        owner_agent_id,
        canonical_config_dir,
        native_session_id,
        remote_session_id,
        target_agent_id,
        None,
        is_windows,
    )
}

fn find_own_session_by_acp(
    sessions_index: &Value,
    agent_id: &str,
    acp_session_id: &str,
) -> Option<(String, String)> {
    if acp_session_id.is_empty() {
        return None;
    }
    let sessions = sessions_index.get("sessions")?.as_array()?;
    for row in sessions {
        let Some(rec) = row.as_object() else {
            continue;
        };
        if rec.get("agentId").and_then(Value::as_str) == Some(agent_id)
            && rec.get("acpSessionId").and_then(Value::as_str) == Some(acp_session_id)
            && let Some(id) = rec.get("id").and_then(Value::as_str)
        {
            let project_path = rec
                .get("projectPath")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            return Some((id.to_owned(), project_path));
        }
    }
    None
}

fn is_taken_earlier(sessions_index: &Value, agent_id: &str, acp_session_id: &str) -> bool {
    if acp_session_id.is_empty() {
        return false;
    }
    let Some(sessions) = sessions_index.get("sessions").and_then(Value::as_array) else {
        return false;
    };
    sessions.iter().any(|row| {
        row.get("earlier")
            .and_then(Value::as_array)
            .is_some_and(|earlier| {
                earlier.iter().any(|item| {
                    item.get("agentId").and_then(Value::as_str) == Some(agent_id)
                        && item.get("acpSessionId").and_then(Value::as_str) == Some(acp_session_id)
                })
            })
    })
}

// ============================================================================
// Discovery & ephemeral preview entrypoints
// ============================================================================

fn matches_query(session: &DiscoveredSession, raw_query: &str) -> bool {
    if let Some(parsed) = parse_resume_query(raw_query) {
        if let Some(ref hint) = parsed.harness_hint
            && &session.harness_id != hint
        {
            return false;
        }
        let target = parsed.session_id.to_ascii_lowercase();
        return session
            .acp_session_id
            .to_ascii_lowercase()
            .contains(&target)
            || session
                .remote_session_id
                .as_deref()
                .is_some_and(|r| r.to_ascii_lowercase().contains(&target));
    }
    let lower_query = raw_query.trim().to_ascii_lowercase();
    let words: Vec<&str> = lower_query.split_whitespace().collect();
    if words.is_empty() {
        return true;
    }
    let haystack = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        session.title.as_deref().unwrap_or(""),
        session.first_prompt.as_deref().unwrap_or(""),
        session.cwd.as_deref().unwrap_or(""),
        session.attributed_project_path.as_deref().unwrap_or(""),
        session.worktree_path.as_deref().unwrap_or(""),
        session.worktree_branch.as_deref().unwrap_or(""),
        session.acp_session_id,
        session.remote_session_id.as_deref().unwrap_or(""),
        session.model.as_deref().unwrap_or(""),
        session.harness_id,
    )
    .to_ascii_lowercase();
    words.iter().all(|w| haystack.contains(w))
}

#[allow(clippy::too_many_arguments)]
fn build_protocol_discovered_session(
    sessions_index: &Value,
    harness_id: &str,
    agent_id: &str,
    config_dir: Option<&str>,
    canonical_config_dir: &str,
    item: &protocol::ProtocolListedSession,
    attributor: &mut WorktreeAttributor,
    is_windows: bool,
) -> DiscoveredSession {
    let attr = item
        .cwd
        .as_deref()
        .map(|c| attributor.attribute(c, is_windows));
    let cwd_exists = attr.as_ref().is_some_and(|a| a.cwd_exists);
    let attributed_project_path = attr
        .as_ref()
        .map(|a| a.attributed_project_path.clone())
        .or_else(|| item.cwd.clone());
    let tier = if !item.can_load && item.can_resume {
        "resumable".to_owned()
    } else {
        "native".to_owned()
    };
    let history_in_original_tool = tier == "resumable";
    let dedupe_key = session_import_dedupe_key(
        harness_id,
        (!canonical_config_dir.is_empty()).then_some(canonical_config_dir),
        &item.session_id,
        is_windows,
    );
    let imported_match = find_imported_session_in_index_with_default(
        sessions_index,
        harness_id,
        Some(agent_id),
        canonical_config_dir,
        &item.session_id,
        None,
        None,
        None,
        is_windows,
    );
    DiscoveredSession {
        dedupe_key,
        harness_id: harness_id.to_owned(),
        agent_id: Some(agent_id.to_owned()),
        acp_session_id: item.session_id.clone(),
        remote_session_id: None,
        title: sanitize_snippet(item.title.as_deref(), MAX_TITLE_CHARS),
        first_prompt: None,
        created_at: None,
        updated_at: item.updated_at.clone(),
        model: None,
        message_count: None,
        cwd: item.cwd.clone(),
        cwd_exists,
        attributed_project_path,
        worktree_path: attr.as_ref().and_then(|a| a.worktree_path.clone()),
        worktree_branch: attr.as_ref().and_then(|a| a.branch.clone()),
        external_worktree: attr.as_ref().is_some_and(|a| a.external_worktree),
        config_dir: config_dir.map(str::to_owned),
        canonical_config_dir: canonical_config_dir.to_owned(),
        unregistered_config_dir: false,
        can_register_config_dir: false,
        suggested_agent_name: None,
        tier,
        history_in_original_tool,
        channel: "protocol".to_owned(),
        cache: None,
        held: false,
        imported: imported_match.is_some(),
        imported_session_id: imported_match.as_ref().map(|m| m.0.clone()),
        imported_project_path: imported_match.map(|m| m.1),
        source_file: None,
    }
}

pub fn discover_importable(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    params: &DiscoverParams,
) -> Result<DiscoverResult, &'static str> {
    discover_importable_at(profile, raw_settings, env, params, current_time_ms(), None)
}

/// Deterministic variant of `discover_importable` allowing callers and tests to supply
/// `now_ms` and Kettu's own running agent PIDs for external holder detection.
pub fn discover_importable_at(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    params: &DiscoverParams,
    now_ms: u64,
    own_pids: Option<&HashSet<u32>>,
) -> Result<DiscoverResult, &'static str> {
    let is_win = env.is_windows;
    let projects_index = read_projects_index(profile)?;
    let sessions_index = read_sessions_index(profile)?;

    let registered_project_keys: HashSet<String> = projects_index
        .get("projects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r.get("archivedAt").is_none_or(Value::is_null))
        .filter_map(|r| r.get("path").and_then(Value::as_str))
        .map(|p| path_key(p, is_win))
        .collect();

    let harnesses: Vec<&'static str> = match &params.harness_ids {
        Some(list) if !list.is_empty() => DISK_DISCOVERY_HARNESSES
            .iter()
            .copied()
            .filter(|h| list.iter().any(|x| x == h))
            .collect(),
        _ => DISK_DISCOVERY_HARNESSES.to_vec(),
    };

    let mut targets = Vec::new();
    for harness in harnesses {
        targets.extend(discover_config_targets_for_harness(
            harness,
            env,
            raw_settings,
            &[],
            params.include_unregistered,
        ));
    }

    let mut attributor = WorktreeAttributor::default();
    let mut by_key: HashMap<String, DiscoveredSession> = HashMap::new();
    let mut unregistered_dirs: HashMap<String, UnregisteredConfigDir> = HashMap::new();
    let mut warnings = Vec::new();

    for target in targets {
        let default_dir_key = canonical_config_dir_key(
            Some(&canonicalize_existing_ancestor(
                &primary_config_dir_for(
                    target.harness_id,
                    env,
                    raw_settings
                        .pointer(&format!("/agents/{}/configDir", target.harness_id))
                        .and_then(Value::as_str),
                ),
                is_win,
            )),
            is_win,
        );
        let records = list_disk_sessions_for_target(
            target.harness_id,
            &target.config_dir,
            env,
            now_ms as i64,
            own_pids,
        );
        if target.unregistered && !records.is_empty() {
            unregistered_dirs
                .entry(target.canonical_config_dir.clone())
                .and_modify(|e| e.session_count += records.len())
                .or_insert_with(|| UnregisteredConfigDir {
                    harness_id: target.harness_id.to_owned(),
                    config_dir: target.config_dir.clone(),
                    canonical_config_dir: target.canonical_config_dir.clone(),
                    suggested_name: target.suggested_name.clone(),
                    can_register: target.can_register,
                    session_count: records.len(),
                });
        }

        for raw in records {
            let dedupe_key = session_import_dedupe_key(
                target.harness_id,
                Some(&target.canonical_config_dir),
                &raw.native_session_id,
                is_win,
            );
            let attr = raw.cwd.as_deref().map(|c| attributor.attribute(c, is_win));
            let cwd_exists = attr.as_ref().is_some_and(|a| a.cwd_exists);
            let attributed_project_path = attr
                .as_ref()
                .map(|a| a.attributed_project_path.clone())
                .or_else(|| raw.cwd.clone());
            let worktree_path = attr.as_ref().and_then(|a| a.worktree_path.clone());
            let worktree_branch = attr.as_ref().and_then(|a| a.branch.clone());
            let external_worktree = attr.as_ref().is_some_and(|a| a.external_worktree);

            let (tier, history_in_original_tool) = if target.unregistered {
                ("replica".to_owned(), false)
            } else if !cwd_exists && raw.cwd.is_some() {
                ("replica".to_owned(), false)
            } else if raw.preferred_tier == "resumable" {
                ("resumable".to_owned(), raw.history_in_original_tool)
            } else if raw.preferred_tier == "replica" {
                ("replica".to_owned(), false)
            } else {
                ("native".to_owned(), false)
            };

            let imported_match = find_imported_session_in_index_with_default(
                &sessions_index,
                target.harness_id,
                target.agent_id.as_deref(),
                &target.canonical_config_dir,
                &raw.native_session_id,
                raw.remote_session_id.as_deref(),
                None,
                Some(&default_dir_key),
                is_win,
            );

            let session = DiscoveredSession {
                dedupe_key: dedupe_key.clone(),
                harness_id: target.harness_id.to_owned(),
                agent_id: target.agent_id.clone(),
                acp_session_id: raw.native_session_id,
                remote_session_id: raw.remote_session_id,
                title: raw.title,
                first_prompt: raw.first_prompt,
                created_at: to_iso_timestamp(raw.created_at_ms),
                updated_at: to_iso_timestamp(raw.updated_at_ms),
                model: raw.model,
                message_count: raw.message_count,
                cwd: raw.cwd,
                cwd_exists,
                attributed_project_path,
                worktree_path,
                worktree_branch,
                external_worktree,
                config_dir: Some(target.config_dir.clone()),
                canonical_config_dir: target.canonical_config_dir.clone(),
                unregistered_config_dir: target.unregistered,
                can_register_config_dir: target.can_register,
                suggested_agent_name: target.unregistered.then(|| target.suggested_name.clone()),
                tier,
                history_in_original_tool,
                channel: "disk".to_owned(),
                cache: raw.cache,
                held: raw.held,
                imported: imported_match.is_some(),
                imported_session_id: imported_match.as_ref().map(|m| m.0.clone()),
                imported_project_path: imported_match.map(|m| m.1),
                source_file: raw.source_file,
            };
            by_key.entry(dedupe_key).or_insert(session);
        }
    }

    if params.include_protocol {
        let explicit_filter = params.harness_ids.as_ref().filter(|list| !list.is_empty());
        for agent in registered_agents_from_raw(raw_settings) {
            if agent.disabled
                || supports_disk_discovery(&agent.harness_id)
                || !protocol::supports_acp_launch(&agent.harness_id)
            {
                continue;
            }
            if let Some(list) = explicit_filter
                && !list.iter().any(|h| h == &agent.harness_id)
            {
                continue;
            }
            let cfg_opt = agent
                .config_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let canonical_cfg = cfg_opt
                .map(|d| {
                    canonical_config_dir_key(
                        Some(&canonicalize_existing_ancestor(d, is_win)),
                        is_win,
                    )
                })
                .unwrap_or_default();
            match protocol::list_protocol_sessions(
                raw_settings,
                env,
                &agent.harness_id,
                &agent.id,
                cfg_opt,
                params.project_path.as_deref(),
                params.project_path.as_deref(),
            ) {
                Ok(listed) => {
                    for item in listed {
                        let sess = build_protocol_discovered_session(
                            &sessions_index,
                            &agent.harness_id,
                            &agent.id,
                            cfg_opt,
                            &canonical_cfg,
                            &item,
                            &mut attributor,
                            is_win,
                        );
                        by_key
                            .entry(sess.dedupe_key.clone())
                            .and_modify(|existing| {
                                if existing.channel != sess.channel {
                                    existing.channel = "merged".to_owned();
                                }
                                if existing.title.is_none() {
                                    existing.title = sess.title.clone();
                                }
                                if existing.cwd.is_none() {
                                    existing.cwd = sess.cwd.clone();
                                    existing.cwd_exists = sess.cwd_exists;
                                    existing.attributed_project_path =
                                        sess.attributed_project_path.clone();
                                }
                            })
                            .or_insert(sess);
                    }
                }
                Err(code) => {
                    if explicit_filter.is_some() {
                        warnings.push(json!({
                            "harnessId": agent.harness_id,
                            "agentId": agent.id,
                            "message": code,
                        }));
                    }
                }
            }
        }
    }

    let project_filter = params
        .project_path
        .as_deref()
        .map(|p| normalize_local_path(p, is_win));

    let mut filtered: Vec<DiscoveredSession> = by_key
        .into_values()
        .filter(|s| {
            if params.hide_empty && s.message_count == Some(0) {
                return false;
            }
            if params.hide_imported && s.imported {
                return false;
            }
            if let Some(ref pf) = project_filter {
                let direct = s.cwd.as_deref().is_some_and(|c| same_path(c, pf, is_win));
                let attr = s
                    .attributed_project_path
                    .as_deref()
                    .is_some_and(|a| same_path(a, pf, is_win));
                if !direct && !attr {
                    return false;
                }
            }
            if let Some(ref q) = params.query
                && !q.trim().is_empty()
                && !matches_query(s, q)
            {
                return false;
            }
            true
        })
        .collect();

    filtered.sort_by(|a, b| {
        let ta = a
            .updated_at
            .as_deref()
            .and_then(|s| s.parse::<Timestamp>().ok())
            .map(|t| t.as_millisecond())
            .unwrap_or(0);
        let tb = b
            .updated_at
            .as_deref()
            .and_then(|s| s.parse::<Timestamp>().ok())
            .map(|t| t.as_millisecond())
            .unwrap_or(0);
        tb.cmp(&ta)
            .then_with(|| a.acp_session_id.cmp(&b.acp_session_id))
    });

    // Aggregate projects across filtered sessions.
    let mut proj_map: HashMap<String, (String, usize, usize, Option<i64>, HashSet<String>)> =
        HashMap::new();
    for s in &filtered {
        let Some(ref p) = s.attributed_project_path else {
            continue;
        };
        let key = path_key(p, is_win);
        let updated = s
            .updated_at
            .as_deref()
            .and_then(|ts| ts.parse::<Timestamp>().ok())
            .map(|t| t.as_millisecond());
        let entry = proj_map
            .entry(key)
            .or_insert_with(|| (p.clone(), 0, 0, None, HashSet::new()));
        entry.1 += 1;
        if !s.imported {
            entry.2 += 1;
        }
        if let Some(u) = updated {
            entry.3 = Some(entry.3.map_or(u, |prev| prev.max(u)));
        }
        entry.4.insert(s.harness_id.clone());
    }
    let mut projects_out: Vec<Value> = proj_map
        .into_iter()
        .map(|(k, (path, count, importable, latest, harnesses))| {
            let mut h_list: Vec<String> = harnesses.into_iter().collect();
            h_list.sort();
            json!({
                "path": path,
                "registered": registered_project_keys.contains(&k),
                "exists": Path::new(&path).is_dir(),
                "sessionCount": count,
                "importableCount": importable,
                "latestUpdatedAt": latest,
                "worktrees": [],
                "harnesses": h_list,
            })
        })
        .collect();
    projects_out.sort_by(|a, b| {
        b["latestUpdatedAt"]
            .as_i64()
            .unwrap_or(0)
            .cmp(&a["latestUpdatedAt"].as_i64().unwrap_or(0))
    });

    let total = filtered.len();
    let page_size = params.limit.clamp(1, MAX_DISCOVER_LIMIT);
    let offset = params
        .cursor
        .as_deref()
        .and_then(|c| c.parse::<usize>().ok())
        .unwrap_or(0);
    let page: Vec<DiscoveredSession> = filtered.into_iter().skip(offset).take(page_size).collect();
    let next_cursor = if offset + page_size < total {
        Some((offset + page_size).to_string())
    } else {
        None
    };

    let mut unreg_list: Vec<UnregisteredConfigDir> = unregistered_dirs.into_values().collect();
    unreg_list.sort_by(|a, b| a.config_dir.cmp(&b.config_dir));

    Ok(DiscoverResult {
        sessions: page,
        projects: projects_out,
        unregistered_config_dirs: unreg_list,
        warnings,
        total,
        next_cursor,
    })
}

struct ResolvedImportSource {
    config_dir: String,
    canonical_config_dir: String,
    default_dir_key: String,
    owner_agent_id: Option<String>,
    unregistered: bool,
    can_register: bool,
    suggested_name: String,
    known_source: bool,
}

fn resolve_import_source(
    harness_id: &str,
    agent_id: Option<&str>,
    requested_config_dir: Option<&str>,
    raw_settings: &Value,
    env: &DetectEnv,
) -> Option<ResolvedImportSource> {
    let is_win = env.is_windows;
    let static_harness = crate::desktop::agents::catalog::HARNESS_ORDER
        .iter()
        .copied()
        .find(|&h| h == harness_id)?;
    let default_override = raw_settings
        .pointer(&format!("/agents/{harness_id}/configDir"))
        .and_then(Value::as_str);
    let default_dir = primary_config_dir_for(harness_id, env, default_override);
    let default_dir_key = canonical_config_dir_key(
        Some(&canonicalize_existing_ancestor(&default_dir, is_win)),
        is_win,
    );

    let agent_override = agent_id.and_then(|aid| {
        if aid == harness_id {
            default_override.map(str::to_owned)
        } else {
            raw_settings
                .get("addedAgents")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find_map(|item| {
                        (item.get("id").and_then(Value::as_str) == Some(aid))
                            .then(|| {
                                item.get("configDir")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                            })
                            .flatten()
                    })
                })
        }
    });

    let requested = requested_config_dir
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let chosen_dir = match requested {
        Some(dir) => primary_config_dir_for(harness_id, env, Some(dir)),
        None => primary_config_dir_for(harness_id, env, agent_override.as_deref()),
    };
    let canonical_dir = canonical_config_dir_key(
        Some(&canonicalize_existing_ancestor(&chosen_dir, is_win)),
        is_win,
    );

    let discovered_targets =
        discover_config_targets_for_harness(static_harness, env, raw_settings, &[], true);
    if let Some(matched) = discovered_targets
        .into_iter()
        .find(|t| t.canonical_config_dir == canonical_dir)
    {
        return Some(ResolvedImportSource {
            config_dir: matched.config_dir,
            canonical_config_dir: matched.canonical_config_dir,
            default_dir_key,
            owner_agent_id: matched.agent_id,
            unregistered: matched.unregistered,
            can_register: matched.can_register,
            suggested_name: matched.suggested_name,
            known_source: true,
        });
    }

    let known_source = requested.is_none();
    Some(ResolvedImportSource {
        suggested_name: suggest_agent_name_for_config_dir(harness_id, &chosen_dir),
        config_dir: chosen_dir,
        canonical_config_dir: canonical_dir,
        default_dir_key,
        owner_agent_id: if known_source {
            agent_id
                .filter(|a| harness_of(a) == harness_id)
                .map(str::to_owned)
                .or_else(|| Some(harness_id.to_owned()))
        } else {
            None
        },
        unregistered: !known_source,
        can_register: false,
        known_source,
    })
}

fn resolve_disk_candidate(
    harness_id: &str,
    source: &ResolvedImportSource,
    native_session_id: &str,
    remote_hint: Option<&str>,
    env: &DetectEnv,
    now_ms: i64,
    own_pids: Option<&HashSet<u32>>,
) -> Option<DiscoveredSession> {
    let is_win = env.is_windows;
    let raw = if harness_id == "antigravity" {
        let file = antigravity::find_agy_transcript(&source.config_dir, native_session_id, is_win)?;
        let mut rec = scan_jsonl_file(
            &file,
            native_session_id,
            None,
            is_win,
            antigravity::parse_agy_line,
        )?;
        if rec.cwd.is_none() {
            let map = antigravity::read_agy_workspace_map(&source.config_dir, is_win);
            if let Some(mapped) = map.get(&native_session_id.to_ascii_lowercase()) {
                rec.cwd = Some(mapped.clone());
            }
        }
        rec
    } else if harness_id == "claude-code" {
        let file = outside::find_claude_transcript(&source.config_dir, None, native_session_id)?;
        let mut rec = scan_jsonl_file(&file, native_session_id, None, is_win, parse_claude_line)?;
        if let Some(last) = outside::read_last_request(&file) {
            rec.cache = Some(outside::cache_value_of(&last));
            if last.model.is_some() {
                rec.model = last.model;
            }
        }
        rec.held =
            outside::find_claude_holder(&source.config_dir, &rec.native_session_id, env, own_pids)
                .is_some();
        rec
    } else {
        list_disk_sessions_for_target(harness_id, &source.config_dir, env, now_ms, own_pids)
            .into_iter()
            .find(|r| {
                r.native_session_id == native_session_id
                    || r.remote_session_id.as_deref() == Some(native_session_id)
                    || remote_hint.is_some_and(|rh| {
                        r.native_session_id == rh || r.remote_session_id.as_deref() == Some(rh)
                    })
            })?
    };

    let attr = raw.cwd.as_deref().map(|c| attribute_directory(c, is_win));
    let cwd_exists = attr.as_ref().is_some_and(|a| a.cwd_exists);
    let attributed_project_path = attr
        .as_ref()
        .map(|a| a.attributed_project_path.clone())
        .or_else(|| raw.cwd.clone());
    let (tier, history_in_original_tool) = if source.unregistered {
        ("replica".to_owned(), false)
    } else if !cwd_exists && raw.cwd.is_some() {
        ("replica".to_owned(), false)
    } else if raw.preferred_tier == "resumable" {
        ("resumable".to_owned(), raw.history_in_original_tool)
    } else if raw.preferred_tier == "replica" {
        ("replica".to_owned(), false)
    } else {
        ("native".to_owned(), false)
    };
    let dedupe_key = session_import_dedupe_key(
        harness_id,
        Some(&source.canonical_config_dir),
        &raw.native_session_id,
        is_win,
    );

    Some(DiscoveredSession {
        dedupe_key,
        harness_id: harness_id.to_owned(),
        agent_id: source.owner_agent_id.clone(),
        acp_session_id: raw.native_session_id,
        remote_session_id: raw.remote_session_id,
        title: raw.title,
        first_prompt: raw.first_prompt,
        created_at: to_iso_timestamp(raw.created_at_ms),
        updated_at: to_iso_timestamp(raw.updated_at_ms),
        model: raw.model,
        message_count: raw.message_count,
        cwd: raw.cwd,
        cwd_exists,
        attributed_project_path,
        worktree_path: attr.as_ref().and_then(|a| a.worktree_path.clone()),
        worktree_branch: attr.as_ref().and_then(|a| a.branch.clone()),
        external_worktree: attr.as_ref().is_some_and(|a| a.external_worktree),
        config_dir: Some(source.config_dir.clone()),
        canonical_config_dir: source.canonical_config_dir.clone(),
        unregistered_config_dir: source.unregistered,
        can_register_config_dir: source.can_register,
        suggested_agent_name: source.unregistered.then(|| source.suggested_name.clone()),
        tier,
        history_in_original_tool,
        channel: "disk".to_owned(),
        cache: raw.cache,
        held: raw.held,
        imported: false,
        imported_session_id: None,
        imported_project_path: None,
        source_file: raw.source_file,
    })
}

/// Ephemeral on-demand preview for a candidate session (never persisted or logged).
#[allow(clippy::too_many_arguments)]
pub fn preview_importable(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    harness_id: &str,
    native_session_id: &str,
    agent_id: Option<&str>,
    config_dir: Option<&str>,
    cwd_hint: Option<&str>,
    known: Option<&DiscoveredSession>,
) -> Result<Value, &'static str> {
    preview_importable_with_own_pids(
        profile,
        raw_settings,
        env,
        harness_id,
        native_session_id,
        agent_id,
        config_dir,
        cwd_hint,
        known,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn preview_importable_with_own_pids(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    harness_id: &str,
    native_session_id: &str,
    agent_id: Option<&str>,
    config_dir: Option<&str>,
    cwd_hint: Option<&str>,
    known: Option<&DiscoveredSession>,
    own_pids: Option<&HashSet<u32>>,
) -> Result<Value, &'static str> {
    let is_win = env.is_windows;
    let source = resolve_import_source(
        harness_id,
        agent_id.or_else(|| known.and_then(|k| k.agent_id.as_deref())),
        config_dir.or_else(|| known.and_then(|k| k.config_dir.as_deref())),
        raw_settings,
        env,
    )
    .ok_or("invalid_request")?;

    if config_dir.is_some() && supports_disk_discovery(harness_id) && !source.known_source {
        return Err("not_found");
    }

    let disk_candidate = if known.is_none() && supports_disk_discovery(harness_id) {
        resolve_disk_candidate(
            harness_id,
            &source,
            native_session_id,
            None,
            env,
            current_time_ms() as i64,
            own_pids,
        )
    } else {
        None
    };
    let protocol_candidate = if known.is_none() && !supports_disk_discovery(harness_id) {
        let eff_agent = agent_id
            .or(source.owner_agent_id.as_deref())
            .unwrap_or(harness_id);
        let cfg_opt = (!source.config_dir.is_empty()).then_some(source.config_dir.as_str());
        match protocol::find_protocol_session(
            raw_settings,
            env,
            harness_id,
            eff_agent,
            cfg_opt,
            cwd_hint,
            native_session_id,
        )? {
            Some(listed) => {
                let mut attributor = WorktreeAttributor::default();
                let sessions_index = read_sessions_index(profile)?;
                Some(build_protocol_discovered_session(
                    &sessions_index,
                    harness_id,
                    eff_agent,
                    cfg_opt,
                    &source.canonical_config_dir,
                    &listed,
                    &mut attributor,
                    is_win,
                ))
            }
            None => return Err("not_found"),
        }
    } else {
        None
    };
    let effective_known = known
        .or(disk_candidate.as_ref())
        .or(protocol_candidate.as_ref());

    let source_hint = effective_known.and_then(|k| k.source_file.as_deref());
    let extracted = extract_turns_detailed(
        harness_id,
        Some(&source.config_dir),
        native_session_id,
        source_hint,
        env,
    );
    let turns = extracted.turns;
    let older_omitted = turns.first().is_some_and(|t| t.older_omitted);

    if effective_known.is_none() && turns.is_empty() {
        return Err("not_found");
    }

    let first_user = turns.iter().find(|t| t.role == "user");
    let last_assistant = turns.iter().rev().find(|t| t.role == "assistant");
    let recent_turns: Vec<Value> = turns
        .iter()
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|t| {
            json!({
                "role": t.role,
                "text": sanitize_preview_text(Some(&t.text)).unwrap_or_default(),
                "at": to_iso_timestamp(t.at),
            })
        })
        .collect();
    let user_turns = turns.iter().filter(|t| t.role == "user").count();

    let mut raw_cwd = effective_known
        .and_then(|k| k.cwd.as_deref())
        .or(cwd_hint)
        .map(|c| normalize_local_path(c, is_win));
    if raw_cwd.is_none() && harness_id == "antigravity" {
        let workspaces = antigravity::read_agy_workspace_map(&source.config_dir, is_win);
        raw_cwd = workspaces
            .get(&native_session_id.to_ascii_lowercase())
            .cloned();
    }
    let attr = raw_cwd.as_deref().map(|c| attribute_directory(c, is_win));
    let sessions_index = read_sessions_index(profile)?;
    let imported = find_imported_session_in_index_with_default(
        &sessions_index,
        harness_id,
        agent_id
            .or(source.owner_agent_id.as_deref())
            .or_else(|| effective_known.and_then(|k| k.agent_id.as_deref())),
        &source.canonical_config_dir,
        native_session_id,
        effective_known.and_then(|k| k.remote_session_id.as_deref()),
        None,
        Some(&source.default_dir_key),
        is_win,
    );

    let mut cache = effective_known.and_then(|k| k.cache.clone());
    let mut held = effective_known.is_some_and(|k| k.held);
    let mut model = effective_known.and_then(|k| k.model.clone());
    if harness_id == "claude-code" {
        let transcript = source_hint.map(Path::to_path_buf).or_else(|| {
            outside::find_claude_transcript(
                &source.config_dir,
                raw_cwd.as_deref(),
                native_session_id,
            )
        });
        if let Some(ref tr) = transcript
            && let Some(last) = outside::read_last_request(tr)
        {
            cache = Some(outside::cache_value_of(&last));
            if model.is_none() && last.model.is_some() {
                model = last.model;
            }
        }
        held = outside::find_claude_holder(&source.config_dir, native_session_id, env, own_pids)
            .is_some();
    }

    let dedupe_key = effective_known
        .map(|k| k.dedupe_key.clone())
        .unwrap_or_else(|| {
            session_import_dedupe_key(
                harness_id,
                Some(&source.canonical_config_dir),
                native_session_id,
                is_win,
            )
        });

    let first_prompt = if older_omitted {
        sanitize_preview_text(
            extracted
                .first_prompt_override
                .as_deref()
                .or_else(|| first_user.map(|t| t.text.as_str()))
                .or_else(|| effective_known.and_then(|k| k.first_prompt.as_deref())),
        )
    } else {
        sanitize_preview_text(
            first_user
                .map(|t| t.text.as_str())
                .or_else(|| effective_known.and_then(|k| k.first_prompt.as_deref())),
        )
    };
    let turn_count_val = if older_omitted || user_turns == 0 {
        Value::Null
    } else {
        Value::from(user_turns)
    };
    let message_count_val = if older_omitted {
        json!(effective_known.and_then(|k| k.message_count))
    } else if !turns.is_empty() {
        Value::from(turns.len())
    } else {
        json!(effective_known.and_then(|k| k.message_count))
    };

    let mut preview = json!({
        "dedupeKey": dedupe_key,
        "harnessId": harness_id,
        "agentId": agent_id
            .or(source.owner_agent_id.as_deref())
            .or_else(|| effective_known.and_then(|k| k.agent_id.as_deref())),
        "nativeSessionId": native_session_id,
        "title": effective_known
            .and_then(|k| k.title.clone())
            .or_else(|| sanitize_snippet(first_user.map(|t| t.text.as_str()), MAX_TITLE_CHARS)),
        "firstPrompt": first_prompt,
        "latestReply": sanitize_preview_text(last_assistant.map(|t| t.text.as_str())),
        "recentTurns": recent_turns,
        "turnCount": turn_count_val,
        "messageCount": message_count_val,
        "createdAt": effective_known
            .and_then(|k| k.created_at.clone())
            .or_else(|| to_iso_timestamp(turns.first().and_then(|t| t.at))),
        "updatedAt": effective_known
            .and_then(|k| k.updated_at.clone())
            .or_else(|| to_iso_timestamp(turns.last().and_then(|t| t.at))),
        "model": model,
        "cwd": raw_cwd,
        "cwdExists": attr.as_ref().is_some_and(|a| a.cwd_exists),
        "attributedProjectPath": attr
            .as_ref()
            .map(|a| a.attributed_project_path.clone())
            .or_else(|| effective_known.and_then(|k| k.attributed_project_path.clone())),
        "worktreePath": attr.as_ref().and_then(|a| a.worktree_path.clone()),
        "worktreeBranch": attr.as_ref().and_then(|a| a.branch.clone()),
        "externalWorktree": attr.as_ref().is_some_and(|a| a.external_worktree),
        "configDir": source.config_dir,
        "unregisteredConfigDir": source.unregistered,
        "canRegisterConfigDir": source.can_register,
        "tier": effective_known
            .map(|k| k.tier.clone())
            .unwrap_or_else(|| if source.unregistered { "replica".to_owned() } else { "native".to_owned() }),
        "historyInOriginalTool": effective_known.is_some_and(|k| k.history_in_original_tool),
        "remoteSessionId": effective_known.and_then(|k| k.remote_session_id.clone()),
        "cache": cache,
        "held": held,
        "imported": imported.is_some(),
        "importedSessionId": imported.as_ref().map(|m| m.0.clone()),
        "importedProjectPath": imported.map(|m| m.1),
    });
    if source.unregistered {
        preview["suggestedAgentName"] = json!(source.suggested_name);
    }
    Ok(preview)
}

// ============================================================================
// Session import & threads.db seeding (Tier A / B / C)
// ============================================================================

fn allocate_scratch_dir(
    profile: &Path,
    now_ms: u64,
    is_windows: bool,
) -> Result<String, &'static str> {
    check_profile_dir(profile)?;
    let scratch_root = profile.join("scratch");
    ensure_private_dir(profile, &scratch_root)?;
    let ts = Timestamp::from_millisecond(now_ms as i64).unwrap_or(Timestamp::UNIX_EPOCH);
    let date_str = ts.to_string();
    let day = date_str.get(..10).unwrap_or("1970-01-01");
    for _ in 0..8 {
        let suffix = random_hex(3)?;
        let candidate = scratch_root.join(format!("scratch-{day}-{suffix}"));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                let real = fs::canonicalize(&candidate).unwrap_or(candidate);
                return Ok(normalize_local_path(&real.to_string_lossy(), is_windows));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("request_failed"),
        }
    }
    Err("request_failed")
}

fn seed_imported_thread(
    profile: &Path,
    session_id: &str,
    agent_id: &str,
    acp_session_id: &str,
    title: Option<&str>,
    tier: &str,
    source_label: &str,
    turns: &[ReplicaTurn],
    takeover_entry_id: Option<&str>,
    now_ms: u64,
) -> Result<(), &'static str> {
    create_threads_db_if_missing(profile)?;
    let db_path = profile.join("state").join("threads.db");
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let mut conn = Connection::open_with_flags(&db_path, flags).map_err(|_| "request_failed")?;
    let _ = conn.busy_timeout(std::time::Duration::from_millis(500));
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| "request_failed")?;
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|_| "request_failed")?;
    if user_version != THREAD_DB_SCHEMA_VERSION {
        return Err("unsupported_version");
    }

    let mut entries: Vec<Value> = Vec::new();
    let mut seq = 1usize;
    if tier == "resumable" {
        entries.push(json!({
            "kind": "notice",
            "id": format!("imp-n-{seq}"),
            "severity": "info",
            "title": format!("Imported from {source_label}"),
            "description": format!("Earlier history stays in {source_label}. Sending a message resumes the session in place."),
            "cause": "imported_resumable",
        }));
        seq += 1;
    } else {
        entries.push(json!({
            "kind": "notice",
            "id": format!("imp-n-{seq}"),
            "severity": "info",
            "title": format!("Imported replica from {source_label}"),
            "description": format!("Transcript imported from {source_label} as a local replica."),
            "cause": "imported_replica",
        }));
        seq += 1;
    }
    if turns.first().is_some_and(|t| t.older_omitted) {
        entries.push(json!({
            "kind": "notice",
            "id": format!("imp-n-{seq}"),
            "severity": "info",
            "title": "Earlier turns omitted",
            "description": format!("Showing the most recent {} turns imported from {source_label}.", turns.len()),
        }));
        seq += 1;
    }

    for turn in turns {
        let trimmed = turn.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if turn.role == "user" {
            let mut item = json!({
                "kind": "user",
                "id": format!("imp-u-{seq}"),
                "content": [{ "type": "text", "text": trimmed }],
            });
            if let Some(at) = turn.at {
                item["at"] = json!(at);
            }
            entries.push(item);
        } else {
            let mut item = json!({
                "kind": "agent",
                "id": format!("imp-a-{seq}"),
                "markdown": trimmed,
                "attachments": [],
                "streaming": false,
            });
            if let Some(at) = turn.at {
                item["at"] = json!(at);
            }
            entries.push(item);
        }
        seq += 1;
    }

    if tier == "replica"
        && let Some(takeover_id) = takeover_entry_id
    {
        let last_id = entries
            .last()
            .and_then(|e| e.get("id"))
            .and_then(Value::as_str);
        let user_turns = turns.iter().filter(|t| t.role == "user").count();
        entries.push(json!({
            "kind": "takeover",
            "id": takeover_id,
            "agentId": agent_id,
            "turns": user_turns,
            "omitted": 0,
            "carried": "",
            "after": last_id,
        }));
    }

    let session_json = serde_json::to_string(&json!({
        "title": title,
        "config": [],
        "commands": [],
        "usage": null,
        "subagent": null,
        "context": null,
        "sideChat": null,
        "speed": null,
        "lastRequest": null,
        "turnCache": null,
    }))
    .map_err(|_| "request_failed")?;

    let mut has_zstd = false;
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(entries)")
        && let Ok(mut rows) = stmt.query([])
    {
        while let Ok(Some(row)) = rows.next() {
            if row.get::<_, String>(1).ok().as_deref() == Some("json_zstd") {
                has_zstd = true;
                break;
            }
        }
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| "request_failed")?;
    tx.execute(
        "INSERT OR REPLACE INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            session_id,
            agent_id,
            acp_session_id,
            session_json,
            entries.len() as i64,
            now_ms as i64
        ],
    )
    .map_err(|_| "request_failed")?;
    tx.execute("DELETE FROM entries WHERE session_id = ?1", [session_id])
        .map_err(|_| "request_failed")?;

    let insert_sql = if has_zstd {
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)"
    } else {
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
    };
    {
        let mut stmt = tx.prepare(insert_sql).map_err(|_| "request_failed")?;
        let mut current_turn = 0i64;
        for (idx, entry) in entries.iter().enumerate() {
            let pos = (idx + 1) as i64;
            let kind = entry
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("notice");
            let entry_id = entry.get("id").and_then(Value::as_str).unwrap_or("imp-0");
            if kind == "user" {
                current_turn = pos;
            }
            let raw = serde_json::to_string(entry).map_err(|_| "request_failed")?;
            stmt.execute(params![session_id, pos, current_turn, entry_id, kind, raw])
                .map_err(|_| "request_failed")?;
        }
    }
    tx.commit().map_err(|_| "request_failed")?;
    Ok(())
}

fn check_thread_idle_for_reimport(
    profile: &Path,
    session_id: &str,
    is_windows: bool,
) -> Result<(), &'static str> {
    let db_path = profile.join("state").join("threads.db");
    let outcome = sqlite::with_readonly_sqlite(&db_path, is_windows, |conn| {
        conn.query_row(
            "SELECT session_json FROM threads WHERE session_id = ?1",
            [session_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
    });
    if outcome.missing {
        return Ok(());
    }
    let Some(Some(raw)) = outcome.value else {
        return Ok(());
    };
    let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else {
        return Ok(());
    };
    if matches!(
        obj.get("status").and_then(Value::as_str),
        Some("running" | "awaiting_permission")
    ) {
        return Err("session_busy");
    }
    for key in ["queue", "pendingInterSession"] {
        if obj
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty())
        {
            return Err("session_busy");
        }
    }
    Ok(())
}

fn remove_seeded_thread(profile: &Path, session_id: &str) {
    let db_path = profile.join("state").join("threads.db");
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let Ok(mut conn) = Connection::open_with_flags(&db_path, flags) else {
        return;
    };
    let _ = conn.busy_timeout(std::time::Duration::from_millis(250));
    let Ok(tx) = conn.transaction_with_behavior(TransactionBehavior::Immediate) else {
        return;
    };
    let _ = tx.execute("DELETE FROM entries WHERE session_id = ?1", [session_id]);
    let _ = tx.execute("DELETE FROM threads WHERE session_id = ?1", [session_id]);
    let _ = tx.commit();
}

pub fn import_session(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    params: ImportSessionParams,
    known: Option<&DiscoveredSession>,
    now_ms: u64,
) -> Result<ImportedSessionSummary, ImportSessionError> {
    import_session_with_own_pids(profile, raw_settings, env, params, known, now_ms, None)
}

pub fn import_session_with_own_pids(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    params: ImportSessionParams,
    known: Option<&DiscoveredSession>,
    now_ms: u64,
    own_pids: Option<&HashSet<u32>>,
) -> Result<ImportedSessionSummary, ImportSessionError> {
    let is_win = env.is_windows;
    let target_agent_id = params
        .continue_with_agent_id
        .as_deref()
        .unwrap_or(&params.agent_id)
        .to_owned();
    if !is_agent_id(&target_agent_id) {
        return Err(ImportSessionError::Code(
            "invalid_request",
            format!("Unknown agent: {target_agent_id}"),
        ));
    }

    let registered = registered_agents_from_raw(raw_settings);
    if let Some(target_rec) = registered.iter().find(|a| a.id == target_agent_id)
        && target_rec.disabled
    {
        return Err(ImportSessionError::Code(
            "agent_unavailable",
            format!("Agent {target_agent_id} is disabled"),
        ));
    }

    let source_harness = params.source_harness_id.as_str();
    let requested_config_dir = params
        .config_dir
        .as_deref()
        .or_else(|| known.and_then(|k| k.config_dir.as_deref()));
    let source = resolve_import_source(
        source_harness,
        Some(&params.agent_id),
        requested_config_dir,
        raw_settings,
        env,
    )
    .ok_or_else(|| {
        ImportSessionError::Code(
            "invalid_request",
            format!("Unknown harness: {source_harness}"),
        )
    })?;

    if params.config_dir.is_some()
        && supports_disk_discovery(source_harness)
        && !source.known_source
    {
        return Err(ImportSessionError::UnregisteredConfigDir {
            config_dir: source.config_dir.clone(),
            message: format!(
                "Not a recognized configuration directory for {source_harness}: {}",
                source.config_dir
            ),
        });
    }

    let target_source_canonical = resolve_import_source(
        source_harness,
        Some(&target_agent_id),
        None,
        raw_settings,
        env,
    )
    .map(|s| s.canonical_config_dir)
    .unwrap_or_default();
    let switching_agent = params.continue_with_agent_id.is_some()
        && (target_agent_id != params.agent_id
            || harness_of(&target_agent_id) != source_harness
            || source.canonical_config_dir != target_source_canonical);

    // Resolve fresh disk candidate (never relying solely on a stale discovery cache).
    let mut candidate: Option<DiscoveredSession> = None;
    if let Some(k) = known {
        let source_still_valid = k
            .source_file
            .as_ref()
            .is_none_or(|p| fs::metadata(p).is_ok_and(|m| m.is_file()));
        if source_still_valid {
            let mut refreshed = k.clone();
            refreshed.config_dir = Some(source.config_dir.clone());
            refreshed.canonical_config_dir = source.canonical_config_dir.clone();
            refreshed.unregistered_config_dir = source.unregistered;
            refreshed.can_register_config_dir = source.can_register;
            if refreshed.agent_id.is_none() {
                refreshed.agent_id = source.owner_agent_id.clone();
            }
            candidate = Some(refreshed);
        }
    }
    if candidate.is_none() && supports_disk_discovery(source_harness) && source.known_source {
        candidate = resolve_disk_candidate(
            source_harness,
            &source,
            &params.acp_session_id,
            params.remote_session_id.as_deref(),
            env,
            now_ms as i64,
            own_pids,
        );
    } else if candidate.is_none()
        && !supports_disk_discovery(source_harness)
        && params.replica_turns.is_none()
    {
        let cwd_hint = params
            .override_cwd
            .as_deref()
            .or_else(|| params.project_path.as_ref().and_then(|o| o.as_deref()));
        let cfg_opt = (!source.config_dir.is_empty()).then_some(source.config_dir.as_str());
        let listed = protocol::find_protocol_session(
            raw_settings,
            env,
            source_harness,
            &params.agent_id,
            cfg_opt,
            cwd_hint,
            &params.acp_session_id,
        )
        .map_err(|code| {
            ImportSessionError::Code(
                code,
                format!("Agent {source_harness} is unavailable for session lookup"),
            )
        })?;
        let Some(item) = listed else {
            return Err(ImportSessionError::Code(
                "not_found",
                format!(
                    "Session {} was not found in {source_harness}",
                    params.acp_session_id
                ),
            ));
        };
        let mut attributor = WorktreeAttributor::default();
        let empty_idx = json!({ "version": 1, "sessions": [] });
        candidate = Some(build_protocol_discovered_session(
            &empty_idx,
            source_harness,
            source.owner_agent_id.as_deref().unwrap_or(&params.agent_id),
            cfg_opt,
            &source.canonical_config_dir,
            &item,
            &mut attributor,
            is_win,
        ));
    }

    let unregistered = source.unregistered;
    if unregistered
        && params.tier.as_deref() != Some("replica")
        && !switching_agent
        && params.replica_turns.is_none()
    {
        return Err(ImportSessionError::UnregisteredConfigDir {
            config_dir: source.config_dir.clone(),
            message: "Configuration directory is not registered as an agent".to_owned(),
        });
    }

    let no_project = params.no_project
        || matches!(params.project_path, Some(None))
        || (params.override_cwd.is_none()
            && candidate.as_ref().and_then(|k| k.cwd.as_deref()).is_none()
            && params
                .project_path
                .as_ref()
                .and_then(|o| o.as_deref())
                .is_none());

    let mut effective_tier = if let Some(ref t) = params.tier {
        t.clone()
    } else if switching_agent || params.replica_turns.is_some() || unregistered {
        "replica".to_owned()
    } else if source_harness == "zcode"
        || candidate.as_ref().is_some_and(|k| k.tier == "resumable")
        || params.remote_session_id.is_some()
    {
        "resumable".to_owned()
    } else if candidate.as_ref().is_some_and(|k| k.tier == "replica") {
        "replica".to_owned()
    } else {
        "native".to_owned()
    };

    if no_project
        && !unregistered
        && !candidate
            .as_ref()
            .is_some_and(|k| k.history_in_original_tool)
        && candidate.as_ref().and_then(|k| k.cwd.as_deref()).is_some()
        && !opens_in_any_folder(source_harness)
    {
        effective_tier = "replica".to_owned();
    }

    if params.fork && effective_tier == "resumable" {
        return Err(ImportSessionError::Code(
            "agent_unavailable",
            format!("{source_harness} does not support native session fork"),
        ));
    }
    if params.fork
        && effective_tier == "native"
        && !protocol::target_supports_native_fork(&target_agent_id, source_harness)
    {
        return Err(ImportSessionError::Code(
            "agent_unavailable",
            format!("{target_agent_id} does not support native session fork"),
        ));
    }

    let (resolved_project_path, exec_cwd_for_lookup, worktree_value, branch, scratch) =
        if no_project {
            (None, None, None, None, true)
        } else {
            let raw_exec_cwd = params
                .override_cwd
                .as_deref()
                .or_else(|| candidate.as_ref().and_then(|k| k.cwd.as_deref()))
                .or_else(|| params.project_path.as_ref().and_then(|o| o.as_deref()))
                .ok_or_else(|| {
                    ImportSessionError::Code(
                        "invalid_request",
                        "projectPath or overrideCwd is required".to_owned(),
                    )
                })?;
            let attr = attribute_directory(raw_exec_cwd, is_win);
            if !attr.cwd_exists {
                // Allow Tier C replica fallback to explicit existing projectPath if given.
                let explicit_project = params.project_path.as_ref().and_then(|o| o.as_deref());
                if let Some(ep) = explicit_project
                    && params.override_cwd.is_none()
                    && (effective_tier == "replica" || params.replica_turns.is_some())
                {
                    let ep_attr = attribute_directory(ep, is_win);
                    if ep_attr.cwd_exists {
                        let clean = normalize_local_path(&ep_attr.attributed_project_path, is_win);
                        (
                            Some(clean.clone()),
                            Some(clean),
                            None,
                            ep_attr.branch,
                            false,
                        )
                    } else {
                        return Err(ImportSessionError::CwdMissing {
                            missing_cwd: raw_exec_cwd.to_owned(),
                            message: format!("Working directory is missing: {raw_exec_cwd}"),
                        });
                    }
                } else {
                    return Err(ImportSessionError::CwdMissing {
                        missing_cwd: raw_exec_cwd.to_owned(),
                        message: format!("Working directory is missing: {raw_exec_cwd}"),
                    });
                }
            } else {
                let exec_real = fs::canonicalize(raw_exec_cwd)
                    .map(|p| normalize_local_path(&p.to_string_lossy(), is_win))
                    .unwrap_or_else(|_| normalize_local_path(raw_exec_cwd, is_win));
                if attr.external_worktree
                    && let Some(ref wt_path) = attr.worktree_path
                {
                    let wt_real = fs::canonicalize(wt_path)
                        .map(|p| normalize_local_path(&p.to_string_lossy(), is_win))
                        .unwrap_or_else(|_| wt_path.clone());
                    let main_root = normalize_local_path(&attr.attributed_project_path, is_win);
                    let mut wt_obj = json!({
                        "path": wt_real,
                        "branch": attr.branch.as_deref().unwrap_or("HEAD"),
                        "base": "",
                        "baseOid": attr.head_oid.as_deref().unwrap_or(""),
                        "externalWorktree": true,
                    });
                    if !same_path(&exec_real, &wt_real, is_win) {
                        wt_obj["cwd"] = json!(exec_real);
                    }
                    (
                        Some(main_root),
                        Some(exec_real),
                        Some(wt_obj),
                        attr.branch,
                        false,
                    )
                } else {
                    let explicit_proj = params.project_path.as_ref().and_then(|o| o.as_deref());
                    let proj = explicit_proj
                        .and_then(|p| fs::canonicalize(p).ok())
                        .map(|p| normalize_local_path(&p.to_string_lossy(), is_win))
                        .unwrap_or_else(|| exec_real.clone());
                    let wt = if params.external_worktree {
                        Some(json!({
                            "path": exec_real,
                            "branch": attr.branch.as_deref().unwrap_or("HEAD"),
                            "base": "",
                            "baseOid": attr.head_oid.as_deref().unwrap_or(""),
                            "externalWorktree": true,
                        }))
                    } else {
                        None
                    };
                    (Some(proj), Some(exec_real), wt, attr.branch, false)
                }
            }
        };

    let remote_resume_id = params
        .remote_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            candidate
                .as_ref()
                .and_then(|k| k.remote_session_id.as_deref())
        })
        .unwrap_or(&params.acp_session_id)
        .to_owned();
    let lookup_session_id = if effective_tier == "resumable" {
        remote_resume_id.as_str()
    } else {
        params.acp_session_id.as_str()
    };

    let _guard = session_write_guard()
        .map_err(|c| ImportSessionError::Code(c, "Session store lock failed".to_owned()))?;
    let mut sessions_index = read_sessions_index(profile)
        .map_err(|c| ImportSessionError::Code(c, "Failed to read sessions.json".to_owned()))?;

    // Idempotent dedupe unless forking.
    if !params.fork {
        let own_match = (effective_tier != "replica")
            .then(|| find_own_session_by_acp(&sessions_index, &target_agent_id, lookup_session_id))
            .flatten();
        let existing_match = own_match.or_else(|| {
            find_imported_session_in_index_with_default(
                &sessions_index,
                source_harness,
                source
                    .owner_agent_id
                    .as_deref()
                    .or_else(|| candidate.as_ref().and_then(|k| k.agent_id.as_deref())),
                &source.canonical_config_dir,
                &params.acp_session_id,
                Some(&remote_resume_id),
                params.continue_with_agent_id.as_deref(),
                Some(&source.default_dir_key),
                is_win,
            )
        });

        if let Some((existing_id, _)) = existing_match {
            let arr = sessions_index
                .get_mut("sessions")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| {
                    ImportSessionError::Code("request_failed", "Invalid sessions index".to_owned())
                })?;
            if let Some(existing) = arr
                .iter_mut()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(existing_id.as_str()))
            {
                if existing.get("movedChat").is_some_and(|v| !v.is_null()) {
                    return Err(ImportSessionError::Code(
                        "operation_restricted",
                        "This chat belongs to a Bot that lives on another computer".to_owned(),
                    ));
                }
                let mut changed = false;
                if let Some(ref target_proj) = resolved_project_path
                    && !scratch
                    && existing.get("origin").and_then(Value::as_str) == Some("user")
                    && existing.get("parentId").is_none_or(Value::is_null)
                    && existing.get("worktree").is_none_or(Value::is_null)
                    && existing
                        .get("projectPath")
                        .and_then(Value::as_str)
                        .is_some_and(|p| !same_path(p, target_proj, is_win))
                {
                    check_thread_idle_for_reimport(profile, &existing_id, is_win).map_err(|c| {
                        ImportSessionError::Code(c, "Session is currently busy".to_owned())
                    })?;
                    if let Some(obj) = existing.as_object_mut() {
                        obj.insert("projectPath".to_owned(), json!(target_proj));
                        obj.remove("scratch");
                        changed = true;
                    }
                }
                if existing.get("archivedAt").is_some_and(|v| !v.is_null())
                    && existing.get("parentId").is_none_or(Value::is_null)
                    && let Some(obj) = existing.as_object_mut()
                {
                    obj.remove("archivedAt");
                    changed = true;
                }
                let backfill_title = sanitize_snippet(
                    params
                        .title
                        .as_deref()
                        .or_else(|| candidate.as_ref().and_then(|k| k.title.as_deref())),
                    MAX_TITLE_CHARS,
                );
                if existing.get("title").is_none_or(Value::is_null)
                    && let Some(ref bt) = backfill_title
                    && let Some(obj) = existing.as_object_mut()
                {
                    obj.insert("title".to_owned(), json!(bt));
                    obj.insert("titleSource".to_owned(), json!("agent"));
                    changed = true;
                }
                let summary = ImportedSessionSummary {
                    id: existing_id,
                    title: existing
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    project_path: existing
                        .get("projectPath")
                        .and_then(Value::as_str)
                        .or(resolved_project_path.as_deref())
                        .unwrap_or("")
                        .to_owned(),
                    agent_id: existing
                        .get("agentId")
                        .and_then(Value::as_str)
                        .unwrap_or(&target_agent_id)
                        .to_owned(),
                    scratch: existing.get("scratch").and_then(Value::as_bool) == Some(true),
                    tier: existing
                        .pointer("/importInfo/tier")
                        .and_then(Value::as_str)
                        .unwrap_or("native")
                        .to_owned(),
                };
                if changed {
                    if params.auto_add_project && !summary.scratch {
                        let _ =
                            add_project_to_index(profile, &summary.project_path, now_ms, is_win);
                    }
                    save_sessions_index(profile, &sessions_index).map_err(|c| {
                        ImportSessionError::Code(c, "Failed to save sessions.json".to_owned())
                    })?;
                }
                return Ok(summary);
            }
        }

        if effective_tier != "replica"
            && is_taken_earlier(&sessions_index, &target_agent_id, lookup_session_id)
        {
            return Err(ImportSessionError::Code(
                "session_busy",
                "This session is already held as an earlier agent in another session".to_owned(),
            ));
        }
    }

    // Refuse simulated success: verify source session existence & live external safety state
    // BEFORE creating any scratch directory, thread row, or sessions.json record.
    let mut prepared_replica_turns: Option<Vec<ReplicaTurn>> = None;
    let mut prepared_resumable_turns: Option<Vec<ReplicaTurn>> = None;
    let mut native_last_request: Option<outside::LastRequest> = None;

    if effective_tier == "replica" {
        let has_explicit_turns = params.replica_turns.is_some();
        let turns = params.replica_turns.unwrap_or_else(|| {
            extract_turns_from_disk(
                source_harness,
                Some(&source.config_dir),
                &params.acp_session_id,
                params
                    .source_file_hint
                    .as_deref()
                    .or_else(|| candidate.as_ref().and_then(|k| k.source_file.as_deref())),
                env,
            )
        });
        if !has_explicit_turns && candidate.is_none() && turns.is_empty() {
            return Err(ImportSessionError::Code(
                "not_found",
                format!(
                    "Session {} was not found for {source_harness}",
                    params.acp_session_id
                ),
            ));
        }
        prepared_replica_turns = Some(turns);
    } else if effective_tier == "resumable" {
        if candidate.is_none() {
            return Err(ImportSessionError::Code(
                "not_found",
                format!(
                    "Session {} was not found for {source_harness}",
                    params.acp_session_id
                ),
            ));
        }
        let turns = if supports_disk_discovery(source_harness) {
            extract_turns_from_disk(
                source_harness,
                Some(&source.config_dir),
                &remote_resume_id,
                params
                    .source_file_hint
                    .as_deref()
                    .or_else(|| candidate.as_ref().and_then(|k| k.source_file.as_deref())),
                env,
            )
        } else {
            Vec::new()
        };
        prepared_resumable_turns = Some(turns);
    } else {
        // Tier A: native hot resume. Must be confirmed on disk or via protocol; never simulate success.
        if candidate.is_none() {
            return Err(ImportSessionError::Code(
                "not_found",
                format!(
                    "Session {} was not found for {source_harness}",
                    params.acp_session_id
                ),
            ));
        }
        if let Some(sf) = candidate.as_ref().and_then(|c| c.source_file.as_deref())
            && !fs::metadata(sf).is_ok_and(|m| m.is_file())
        {
            return Err(ImportSessionError::Code(
                "not_found",
                format!(
                    "Session {} source file is no longer available on disk",
                    params.acp_session_id
                ),
            ));
        }
        if harness_of(&target_agent_id) == "claude-code" {
            if !params.fork
                && !params.acp_session_id.is_empty()
                && let Some(holder) = outside::find_claude_holder(
                    &source.config_dir,
                    &params.acp_session_id,
                    env,
                    own_pids,
                )
            {
                return Err(ImportSessionError::Code(
                    "session_busy",
                    format!(
                        "Claude Code session is currently held open by another process (PID {})",
                        holder.pid
                    ),
                ));
            }
            let transcript_path = candidate
                .as_ref()
                .and_then(|c| c.source_file.clone())
                .or_else(|| params.source_file_hint.clone())
                .or_else(|| {
                    outside::find_claude_transcript(
                        &source.config_dir,
                        exec_cwd_for_lookup.as_deref(),
                        &params.acp_session_id,
                    )
                });
            if let Some(ref path) = transcript_path {
                native_last_request = outside::read_last_request(path);
            }
        }
    }

    let (project_path, created_scratch_dir) = if scratch {
        let dir = allocate_scratch_dir(profile, now_ms, is_win).map_err(|c| {
            ImportSessionError::Code(c, "Failed to create scratch folder".to_owned())
        })?;
        (dir.clone(), Some(dir))
    } else {
        (resolved_project_path.unwrap_or_default(), None)
    };

    let mut effective_acp_session_id = params.acp_session_id.clone();
    let mut created_fork_file: Option<PathBuf> = None;
    if params.fork && effective_tier == "native" {
        if harness_of(&target_agent_id) == "claude-code" && source_harness == "claude-code" {
            let source_hint = candidate
                .as_ref()
                .and_then(|c| c.source_file.as_deref())
                .or(params.source_file_hint.as_deref());
            match protocol::fork_claude_transcript(
                &source.config_dir,
                exec_cwd_for_lookup.as_deref(),
                &params.acp_session_id,
                source_hint,
            ) {
                Ok(forked) => {
                    effective_acp_session_id = forked.session_id;
                    created_fork_file = Some(forked.file_path);
                }
                Err(code) => {
                    if let Some(ref dir) = created_scratch_dir {
                        let _ = fs::remove_dir(dir);
                    }
                    return Err(ImportSessionError::Code(
                        code,
                        format!("Failed to fork Claude Code session ({code})"),
                    ));
                }
            }
        } else {
            let target_harness = harness_of(&target_agent_id);
            let fork_cwd = exec_cwd_for_lookup
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(project_path.as_str());
            let agy_store = (target_harness == "antigravity")
                .then(|| {
                    antigravity::resolve_agy_app_data_dir(
                        &source.config_dir,
                        &params.acp_session_id,
                        is_win,
                    )
                })
                .flatten();
            let cfg_opt = (!source.config_dir.is_empty()).then_some(source.config_dir.as_str());
            match protocol::fork_acp_session(
                raw_settings,
                env,
                target_harness,
                &target_agent_id,
                cfg_opt,
                fork_cwd,
                &params.acp_session_id,
                agy_store.as_deref(),
            ) {
                Ok(new_id) => {
                    effective_acp_session_id = new_id;
                }
                Err(code) => {
                    if let Some(ref dir) = created_scratch_dir {
                        let _ = fs::remove_dir(dir);
                    }
                    return Err(ImportSessionError::Code(
                        code,
                        format!("Failed to fork {target_agent_id} session ({code})"),
                    ));
                }
            }
        }
    }

    let session_id = random_uuid_v4().map_err(|c| {
        if let Some(ref file) = created_fork_file {
            let _ = fs::remove_file(file);
        }
        if let Some(ref dir) = created_scratch_dir {
            let _ = fs::remove_dir(dir);
        }
        ImportSessionError::Code(c, "Failed to generate session id".to_owned())
    })?;
    let title = sanitize_snippet(
        params
            .title
            .as_deref()
            .or_else(|| candidate.as_ref().and_then(|k| k.title.as_deref())),
        MAX_TITLE_CHARS,
    );
    let created_at = params
        .created_at
        .or_else(|| {
            candidate
                .as_ref()
                .and_then(|k| k.created_at.as_deref())
                .and_then(|s| s.parse::<Timestamp>().ok())
                .map(|t| t.as_millisecond())
        })
        .filter(|&v| v > 0)
        .map(|v| v as u64)
        .unwrap_or(now_ms);
    let updated_at = params
        .updated_at
        .or_else(|| {
            candidate
                .as_ref()
                .and_then(|k| k.updated_at.as_deref())
                .and_then(|s| s.parse::<Timestamp>().ok())
                .map(|t| t.as_millisecond())
        })
        .filter(|&v| v > 0)
        .map(|v| v as u64)
        .unwrap_or(now_ms);
    let model = params
        .model
        .clone()
        .or_else(|| candidate.as_ref().and_then(|k| k.model.clone()))
        .or_else(|| native_last_request.as_ref().and_then(|l| l.model.clone()));
    let source_label = find_harness(source_harness)
        .map(|s| s.name)
        .unwrap_or(source_harness);

    let mut import_info = Map::new();
    import_info.insert("tier".to_owned(), json!(effective_tier));
    import_info.insert("sourceHarness".to_owned(), json!(source_harness));
    import_info.insert("sourceSessionId".to_owned(), json!(params.acp_session_id));
    if params.fork {
        import_info.insert("forked".to_owned(), json!(true));
    }
    if !source.canonical_config_dir.is_empty() {
        import_info.insert(
            "sourceConfigDir".to_owned(),
            json!(source.canonical_config_dir),
        );
    }
    if worktree_value.is_some() {
        import_info.insert("externalWorktree".to_owned(), json!(true));
    }

    let mut record = Map::new();
    record.insert("id".to_owned(), json!(session_id));
    record.insert("agentId".to_owned(), json!(target_agent_id));
    record.insert("projectPath".to_owned(), json!(project_path));
    record.insert("title".to_owned(), json!(title));
    if title.is_some() {
        record.insert("titleSource".to_owned(), json!("agent"));
    }
    record.insert("createdAt".to_owned(), json!(created_at));
    record.insert("updatedAt".to_owned(), json!(updated_at));
    record.insert("lastViewedAt".to_owned(), json!(now_ms));
    record.insert("parentId".to_owned(), Value::Null);
    record.insert("origin".to_owned(), json!("user"));
    record.insert("description".to_owned(), Value::Null);
    record.insert("branch".to_owned(), json!(branch));
    if let Some(ref m) = model {
        record.insert("model".to_owned(), json!(m));
    }
    if let Some(wt) = worktree_value {
        record.insert("worktree".to_owned(), wt);
        record.insert("externalWorktree".to_owned(), json!(true));
    }
    if scratch {
        record.insert("scratch".to_owned(), json!(true));
    }
    record.insert("imported".to_owned(), json!(true));
    record.insert("unarchivedAt".to_owned(), json!(now_ms));
    record.insert("importTimeKept".to_owned(), json!(true));
    record.insert("importTitleChecked".to_owned(), json!(true));

    let mut seeded_thread = false;
    if effective_tier == "replica" {
        let turns = prepared_replica_turns.unwrap_or_default();
        let takeover_id = format!(
            "imp-to-{}",
            random_hex(4).unwrap_or_else(|_| "00000000".to_owned())
        );
        record.insert("acpSessionId".to_owned(), json!(""));
        record.insert(
            "earlier".to_owned(),
            json!([{ "agentId": source_harness, "acpSessionId": "", "endedAt": takeover_id }]),
        );
        if !turns.is_empty() {
            record.insert(
                "carry".to_owned(),
                json!({ "entryId": takeover_id, "fromTurn": 1 }),
            );
            record.insert("hasMessages".to_owned(), json!(true));
        }
        record.insert("importInfo".to_owned(), Value::Object(import_info));
        if let Err(c) = seed_imported_thread(
            profile,
            &session_id,
            &target_agent_id,
            "",
            title.as_deref(),
            "replica",
            source_label,
            &turns,
            (!turns.is_empty()).then_some(takeover_id.as_str()),
            now_ms,
        ) {
            if let Some(ref dir) = created_scratch_dir {
                let _ = fs::remove_dir(dir);
            }
            return Err(ImportSessionError::Code(
                c,
                "Failed to seed replica thread".to_owned(),
            ));
        }
        seeded_thread = true;
    } else if effective_tier == "resumable" {
        let turns = prepared_resumable_turns.unwrap_or_default();
        if candidate
            .as_ref()
            .map_or(turns.is_empty(), |k| k.history_in_original_tool)
        {
            import_info.insert("historyInOriginalTool".to_owned(), json!(true));
        }
        record.insert("acpSessionId".to_owned(), json!(remote_resume_id));
        if !turns.is_empty() {
            record.insert("hasMessages".to_owned(), json!(true));
        }
        record.insert("importInfo".to_owned(), Value::Object(import_info));
        if let Err(c) = seed_imported_thread(
            profile,
            &session_id,
            &target_agent_id,
            &remote_resume_id,
            title.as_deref(),
            "resumable",
            source_label,
            &turns,
            None,
            now_ms,
        ) {
            if let Some(ref dir) = created_scratch_dir {
                let _ = fs::remove_dir(dir);
            }
            return Err(ImportSessionError::Code(
                c,
                "Failed to seed resumable thread".to_owned(),
            ));
        }
        seeded_thread = true;
    } else {
        // Tier A: native hot resume with Claude Code prompt-cache & outside settings preservation.
        record.insert("acpSessionId".to_owned(), json!(effective_acp_session_id));
        if harness_of(&target_agent_id) == "claude-code" {
            record.insert("instructionsAhead".to_owned(), json!(true));
            if let Some(ref last) = native_last_request {
                record.insert("cache".to_owned(), outside::cache_value_of(last));
                if let Some(outside_vals) = outside::outside_values_of(last) {
                    record.insert("outside".to_owned(), outside_vals);
                }
            } else if let Some(cache) = candidate.as_ref().and_then(|k| k.cache.clone()) {
                record.insert("cache".to_owned(), cache);
            }
        } else if let Some(cache) = candidate.as_ref().and_then(|k| k.cache.clone()) {
            record.insert("cache".to_owned(), cache);
        }
        record.insert("importInfo".to_owned(), Value::Object(import_info));
    }

    if params.auto_add_project && !scratch {
        match add_project_to_index(profile, &project_path, now_ms, is_win) {
            Ok((owner_path, _)) => {
                record.insert("projectOwner".to_owned(), json!(owner_path));
            }
            Err(c) => {
                if seeded_thread {
                    remove_seeded_thread(profile, &session_id);
                }
                if let Some(ref file) = created_fork_file {
                    let _ = fs::remove_file(file);
                }
                if let Some(ref dir) = created_scratch_dir {
                    let _ = fs::remove_dir(dir);
                }
                return Err(ImportSessionError::Code(
                    c,
                    "Failed to add project".to_owned(),
                ));
            }
        }
    }

    let Some(sessions_arr) = sessions_index
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
    else {
        if seeded_thread {
            remove_seeded_thread(profile, &session_id);
        }
        if let Some(ref file) = created_fork_file {
            let _ = fs::remove_file(file);
        }
        if let Some(ref dir) = created_scratch_dir {
            let _ = fs::remove_dir(dir);
        }
        return Err(ImportSessionError::Code(
            "request_failed",
            "Invalid sessions index".to_owned(),
        ));
    };
    sessions_arr.push(Value::Object(record));
    if let Err(c) = save_sessions_index(profile, &sessions_index) {
        if seeded_thread {
            remove_seeded_thread(profile, &session_id);
        }
        if let Some(ref file) = created_fork_file {
            let _ = fs::remove_file(file);
        }
        if let Some(ref dir) = created_scratch_dir {
            let _ = fs::remove_dir(dir);
        }
        return Err(ImportSessionError::Code(
            c,
            "Failed to save sessions.json".to_owned(),
        ));
    }

    Ok(ImportedSessionSummary {
        id: session_id,
        title,
        project_path,
        agent_id: target_agent_id,
        scratch,
        tier: effective_tier,
    })
}

// ============================================================================
// Register isolated config directory (`migration.registerConfigDir`)
// ============================================================================

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisterConfigDirResult {
    pub agent_id: String,
    pub name: String,
    pub config_dir: String,
    pub already_registered: bool,
}

fn slugify_agent_suffix(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
            prev_dash = false;
        } else if !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 36 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "profile".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub fn register_import_config_dir(
    profile: &Path,
    raw_settings: &Value,
    env: &DetectEnv,
    harness_id: &str,
    config_dir: &str,
    requested_name: Option<&str>,
) -> Result<RegisterConfigDirResult, &'static str> {
    check_profile_dir(profile)?;
    if !is_harness_id(harness_id)
        || harness_id == "fake-agent"
        || !MULTI_AGENT_HARNESSES.contains(&harness_id)
    {
        return Err("invalid_request");
    }

    let is_win = env.is_windows;
    let raw_path = Path::new(config_dir);
    let lmeta = fs::symlink_metadata(raw_path).map_err(|_| "not_found")?;
    if is_symlink_or_reparse(&lmeta) || !lmeta.is_dir() {
        return Err("operation_restricted");
    }
    let resolved = fs::canonicalize(raw_path).map_err(|_| "not_found")?;
    if !resolved.is_dir() {
        return Err("invalid_request");
    }
    let resolved_str = normalize_local_path(&resolved.to_string_lossy(), is_win);
    let wanted_key = canonical_config_dir_key(Some(&resolved_str), is_win);

    // Check isolation of nested credential subdirs for antigravity/zcode.
    let nested_checks: &[&str] = match harness_id {
        "antigravity" => &[".gemini", ".gemini/antigravity-cli"],
        "zcode" => &[".zcode", ".zcode/v2"],
        _ => &[],
    };
    for rel in nested_checks {
        let p = resolved.join(rel);
        if let Ok(m) = fs::symlink_metadata(&p)
            && (is_symlink_or_reparse(&m) || !m.is_dir())
        {
            return Err("operation_restricted");
        }
    }

    // Check if already the default config dir for this harness.
    let default_override = raw_settings
        .pointer(&format!("/agents/{harness_id}/configDir"))
        .and_then(Value::as_str);
    let default_dir = primary_config_dir_for(harness_id, env, default_override);
    let default_key = canonical_config_dir_key(
        Some(&canonicalize_existing_ancestor(&default_dir, is_win)),
        is_win,
    );
    if wanted_key == default_key {
        let name = raw_settings
            .pointer(&format!("/agents/{harness_id}/name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| find_harness(harness_id).map(|s| s.name.to_owned()))
            .unwrap_or_else(|| harness_id.to_owned());
        return Ok(RegisterConfigDirResult {
            agent_id: harness_id.to_owned(),
            name,
            config_dir: default_dir,
            already_registered: true,
        });
    }

    // Read fresh settings.json so we preserve every existing key and addedAgents entry.
    let settings_file = profile.join("settings.json");
    let mut disk_settings: Value = match read_checked_file(&settings_file, MAX_SETTINGS_JSON_BYTES)
    {
        Ok(Some(bytes)) => {
            let v: Value = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            if !v.is_object() {
                return Err("request_failed");
            }
            if v.get("version").and_then(Value::as_u64) != Some(1) {
                return Err("unsupported_version");
            }
            v
        }
        Ok(None) => json!({ "version": 1 }),
        Err(_) => return Err("request_failed"),
    };

    if let Some(arr) = disk_settings.get("addedAgents").and_then(Value::as_array) {
        for item in arr {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                continue;
            };
            if harness_of(id) != harness_id {
                continue;
            }
            let Some(dir) = item.get("configDir").and_then(Value::as_str) else {
                continue;
            };
            let existing_key = canonical_config_dir_key(
                Some(&canonicalize_existing_ancestor(dir, is_win)),
                is_win,
            );
            if existing_key == wanted_key {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                return Ok(RegisterConfigDirResult {
                    agent_id: id.to_owned(),
                    name,
                    config_dir: dir.to_owned(),
                    already_registered: true,
                });
            }
        }
    }

    // Security check matching `host.ts:6358`: only auto-discovered registrable isolated dirs pass.
    let static_harness = crate::desktop::agents::catalog::HARNESS_ORDER
        .iter()
        .copied()
        .find(|&h| h == harness_id)
        .ok_or("invalid_request")?;
    let auto_targets =
        discover_config_targets_for_harness(static_harness, env, &disk_settings, &[], true);
    let is_registrable = auto_targets
        .iter()
        .any(|t| t.unregistered && t.can_register && t.canonical_config_dir == wanted_key);
    if !is_registrable {
        return Err("operation_restricted");
    }

    let chosen_name = requested_name
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_control))
        .map(|s| slice_chars(s, AGENT_NAME_CHARS))
        .unwrap_or_else(|| suggest_agent_name_for_config_dir(harness_id, &resolved_str));

    let root_obj = disk_settings.as_object_mut().ok_or("request_failed")?;
    if !root_obj.contains_key("addedAgents") {
        root_obj.insert("addedAgents".to_owned(), json!([]));
    }
    let added = root_obj
        .get_mut("addedAgents")
        .and_then(Value::as_array_mut)
        .ok_or("request_failed")?;

    let used_ids: HashSet<String> = added
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let base_slug = slugify_agent_suffix(&chosen_name);
    let mut candidate_id = format!("{harness_id}~{base_slug}");
    let mut suffix = 2usize;
    while used_ids.contains(&candidate_id) || !is_agent_id(&candidate_id) {
        let sfx = format!("-{suffix}");
        let head = slice_chars(&base_slug, 40usize.saturating_sub(sfx.len()).max(1));
        candidate_id = format!("{harness_id}~{head}{sfx}");
        suffix += 1;
        if suffix > 10_000 {
            return Err("request_failed");
        }
    }

    let color = AGENT_COLORS[added.len() % AGENT_COLORS.len()];
    added.push(json!({
        "id": candidate_id,
        "name": chosen_name,
        "configDir": resolved_str,
        "created": false,
        "color": color,
    }));

    let mut text = serde_json::to_string(&disk_settings).map_err(|_| "request_failed")?;
    text.push('\n');
    write_file_atomic(&settings_file, text.as_bytes())?;

    Ok(RegisterConfigDirResult {
        agent_id: candidate_id,
        name: chosen_name,
        config_dir: resolved_str,
        already_registered: false,
    })
}

pub fn default_discover_limit() -> usize {
    DEFAULT_DISCOVER_LIMIT
}
