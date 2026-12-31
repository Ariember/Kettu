//! Canonical log-location resolution and cross-instance deduplication for local
//! external agent log scanning, matching `src/agent-host/usage/locations.ts`,
//! `native/host-kernel/src/usage_stats/locations.rs`, and `src/agent-host/agent-details.ts`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::profile_meta::{is_absolute_path, path_key};
use super::{AddedAgentEntry, ParsedSettings, harness_of};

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

#[derive(Debug, Clone)]
pub(super) struct ReaderLocationEntry {
    pub(super) agent_id: String,
    pub(super) locations: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct DedupeResult {
    pub(super) shared_with: HashMap<String, String>,
    #[allow(dead_code)]
    pub(super) canonical_keys: HashMap<String, Vec<String>>,
}

/// Captures non-secret environment variables used for resolving external agent log locations.
#[derive(Debug, Clone, Default)]
pub(super) struct ScanEnv {
    pub(super) home: String,
    pub(super) is_windows: bool,
    pub(super) is_macos: bool,
    pub(super) vars: HashMap<String, String>,
}

impl ScanEnv {
    pub(super) fn from_process() -> Self {
        let is_windows = cfg!(windows);
        let is_macos = cfg!(target_os = "macos");
        let mut vars = HashMap::new();
        for (k, v) in std::env::vars() {
            if !v.trim().is_empty() {
                if is_windows {
                    vars.insert(k.to_ascii_uppercase(), v);
                } else {
                    vars.insert(k, v);
                }
            }
        }
        let home = if is_windows {
            vars.get("USERPROFILE")
                .or_else(|| vars.get("HOME"))
                .cloned()
                .unwrap_or_default()
        } else {
            vars.get("HOME")
                .or_else(|| vars.get("USERPROFILE"))
                .cloned()
                .unwrap_or_default()
        };
        Self {
            home,
            is_windows,
            is_macos,
            vars,
        }
    }

    pub(super) fn get(&self, name: &str) -> Option<&str> {
        let val = if self.is_windows {
            self.vars.get(&name.to_ascii_uppercase())
        } else {
            self.vars.get(name)
        };
        val.map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

pub(super) fn resolve_against_home(home: &str, raw: &str, is_windows: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return home.to_owned();
    }
    let expanded = if trimmed == "~" {
        home.to_owned()
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        join_platform(home, rest, is_windows)
    } else if is_absolute_path(trimmed, is_windows) {
        trimmed.to_owned()
    } else {
        join_platform(home, trimmed, is_windows)
    };
    normalize_separators(&expanded, is_windows)
}

pub(super) fn join_platform(base: &str, child: &str, is_windows: bool) -> String {
    if base.is_empty() {
        return normalize_separators(child, is_windows);
    }
    if child.is_empty() {
        return normalize_separators(base, is_windows);
    }
    if is_absolute_path(child, is_windows) {
        return normalize_separators(child, is_windows);
    }
    let sep = if is_windows { '\\' } else { '/' };
    let b = normalize_separators(base, is_windows);
    let c = normalize_separators(child, is_windows);
    let b_trimmed = b.trim_end_matches(sep);
    let c_trimmed = c.trim_start_matches(sep);
    if b_trimmed.is_empty() {
        format!("{sep}{c_trimmed}")
    } else if c_trimmed.is_empty() {
        b
    } else {
        format!("{b_trimmed}{sep}{c_trimmed}")
    }
}

fn normalize_separators(raw: &str, is_windows: bool) -> String {
    if is_windows {
        raw.replace('/', "\\")
    } else {
        raw.to_owned()
    }
}

fn basename_platform(path: &str, is_windows: bool) -> &str {
    let trimmed = if is_windows {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    };
    if trimmed.is_empty() {
        return "";
    }
    let pos = if is_windows {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match pos {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn dirname_platform(path: &str, is_windows: bool) -> String {
    let trimmed = if is_windows {
        path.trim_end_matches(['\\', '/'])
    } else {
        path.trim_end_matches('/')
    };
    let pos = if is_windows {
        trimmed.rfind(['\\', '/'])
    } else {
        trimmed.rfind('/')
    };
    match pos {
        Some(0) => {
            if is_windows {
                "\\".to_owned()
            } else {
                "/".to_owned()
            }
        }
        Some(idx) => {
            let head = &trimmed[..idx];
            if is_windows && head.len() == 2 && head.as_bytes()[1] == b':' {
                format!("{head}\\")
            } else {
                head.to_owned()
            }
        }
        None => path.to_owned(),
    }
}

fn strip_win_extended(value: &str) -> String {
    if let Some(rest) = value.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = value.strip_prefix("\\\\?\\") {
        rest.to_owned()
    } else {
        value.to_owned()
    }
}

/// Resolves symlinks on the deepest existing ancestor of `resolved`, then re-joins missing segments.
pub(super) fn resolve_existing_ancestor(resolved: &str, is_windows: bool) -> String {
    if is_windows != cfg!(windows) {
        return resolved.to_owned();
    }
    let mut tail: Vec<String> = Vec::new();
    let mut current = resolved.to_owned();
    loop {
        match fs::canonicalize(&current) {
            Ok(real) => {
                let raw = real.to_string_lossy().into_owned();
                let mut out = if is_windows {
                    strip_win_extended(&raw)
                } else {
                    raw
                };
                for seg in tail.into_iter().rev() {
                    if !seg.is_empty() {
                        out = join_platform(&out, &seg, is_windows);
                    }
                }
                return out;
            }
            Err(err) => {
                if !matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) {
                    return resolved.to_owned();
                }
                let parent = dirname_platform(&current, is_windows);
                if parent == current {
                    return resolved.to_owned();
                }
                tail.push(basename_platform(&current, is_windows).to_owned());
                current = parent;
            }
        }
    }
}

pub(super) fn canonical_location_key(raw_path: &str, home: &str, is_windows: bool) -> String {
    let cleaned = if is_windows {
        strip_win_extended(raw_path.trim())
    } else {
        raw_path.trim().to_owned()
    };
    let resolved = resolve_against_home(home, &cleaned, is_windows);
    let canonical = resolve_existing_ancestor(&resolved, is_windows);
    path_key(&canonical, is_windows)
}

/// Deduplicates reader locations across instances of the same harness in priority order.
pub(super) fn deduplicate_reader_locations(
    entries: &[ReaderLocationEntry],
    home: &str,
    is_windows: bool,
) -> DedupeResult {
    let mut shared_with: HashMap<String, String> = HashMap::new();
    let mut canonical_keys: HashMap<String, Vec<String>> = HashMap::new();
    let mut claimed_by_harness: HashMap<&str, HashMap<String, String>> = HashMap::new();

    for entry in entries {
        let keys: Vec<String> = entry
            .locations
            .iter()
            .map(|loc| canonical_location_key(loc, home, is_windows))
            .collect();
        canonical_keys.insert(entry.agent_id.clone(), keys.clone());
        if keys.is_empty() {
            continue;
        }
        let harness = harness_of(&entry.agent_id);
        let claimed = claimed_by_harness.entry(harness).or_default();
        let mut first_owner: Option<String> = None;
        let mut all_claimed = true;
        for key in &keys {
            if let Some(owner) = claimed.get(key) {
                if first_owner.is_none() {
                    first_owner = Some(owner.clone());
                }
            } else {
                all_claimed = false;
                break;
            }
        }
        if all_claimed && let Some(owner) = first_owner {
            shared_with.insert(entry.agent_id.clone(), owner);
            continue;
        }
        for key in keys {
            claimed.entry(key).or_insert_with(|| entry.agent_id.clone());
        }
    }

    DedupeResult {
        shared_with,
        canonical_keys,
    }
}

fn push_unique_path(out: &mut Vec<String>, seen: &mut HashSet<String>, path: String, is_win: bool) {
    let key = path_key(&path, is_win);
    if !key.is_empty() && seen.insert(key) {
        out.push(path);
    }
}

fn discovery_compare_key(raw_path: &str, env: &ScanEnv) -> String {
    let key = canonical_location_key(raw_path, &env.home, env.is_windows);
    if env.is_macos {
        key.to_ascii_lowercase()
    } else {
        key
    }
}

fn discover_extra_prefixed_homes(
    primary_dir: &str,
    default_dir: &str,
    env: &ScanEnv,
    prefix: &str,
    has_logs: impl Fn(&Path) -> bool,
    log_subdirs: &[&str],
    exclude_keys: &HashSet<String>,
) -> Vec<String> {
    let is_win = env.is_windows;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(discovery_compare_key(primary_dir, env));

    let is_excluded = |dir: &str| -> bool {
        if exclude_keys.contains(&discovery_compare_key(dir, env)) {
            return true;
        }
        log_subdirs.iter().any(|sub| {
            let child = join_platform(dir, sub, is_win);
            exclude_keys.contains(&discovery_compare_key(&child, env))
        })
    };

    let mut try_add = |dir: &str| {
        let key = discovery_compare_key(dir, env);
        if seen.contains(&key) || is_excluded(dir) {
            return;
        }
        let path = Path::new(dir);
        if !has_logs(path) {
            return;
        }
        seen.insert(key);
        out.push(dir.to_owned());
    };

    try_add(default_dir);

    let mut roots = Vec::new();
    let mut seen_roots = HashSet::new();
    for cand in [env.home.clone(), dirname_platform(primary_dir, is_win)] {
        if cand.is_empty() {
            continue;
        }
        let key = discovery_compare_key(&cand, env);
        if seen_roots.insert(key) {
            roots.push(cand);
        }
    }

    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            let normalized = name.trim_start_matches('.').to_ascii_lowercase();
            if !normalized.starts_with(prefix) {
                continue;
            }
            let full = join_platform(&root, &name, is_win);
            let full_path = Path::new(&full);
            if !full_path.is_dir() {
                continue;
            }
            if has_logs(full_path) {
                try_add(&full);
                continue;
            }
            // Look one level deeper for profile container folders such as ~/.claude-profiles/work.
            let Ok(subs) = fs::read_dir(full_path) else {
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
                let sub_path = join_platform(&full, &sub_name, is_win);
                if Path::new(&sub_path).is_dir() {
                    try_add(&sub_path);
                }
            }
        }
    }
    out
}

fn claude_desktop_base_dir(env: &ScanEnv) -> String {
    let home = env.home.as_str();
    let is_win = env.is_windows;
    if env.is_macos {
        join_platform(
            &join_platform(
                &join_platform(home, "Library", false),
                "Application Support",
                false,
            ),
            "Claude",
            false,
        )
    } else if is_win {
        let appdata = env
            .get("APPDATA")
            .map(|v| resolve_against_home(home, v, true))
            .unwrap_or_else(|| {
                join_platform(&join_platform(home, "AppData", true), "Roaming", true)
            });
        join_platform(&appdata, "Claude", true)
    } else {
        let xdg = env
            .get("XDG_CONFIG_HOME")
            .map(|v| resolve_against_home(home, v, false))
            .unwrap_or_else(|| join_platform(home, ".config", false));
        join_platform(&xdg, "Claude", false)
    }
}

fn discover_claude_desktop_homes(
    primary_dir: &str,
    existing: &[String],
    env: &ScanEnv,
    exclude_keys: &HashSet<String>,
) -> Vec<String> {
    let is_win = env.is_windows;
    let mut seen = HashSet::new();
    seen.insert(discovery_compare_key(primary_dir, env));
    for dir in existing {
        seen.insert(discovery_compare_key(dir, env));
    }

    let base = claude_desktop_base_dir(env);
    let sessions_root = join_platform(&base, "local-agent-mode-sessions", is_win);
    let Ok(level1) = fs::read_dir(&sessions_root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for org in level1.flatten() {
        let Ok(org_name) = org.file_name().into_string() else {
            continue;
        };
        let org_dir = join_platform(&sessions_root, &org_name, is_win);
        let Ok(level2) = fs::read_dir(&org_dir) else {
            continue;
        };
        for user in level2.flatten() {
            let Ok(user_name) = user.file_name().into_string() else {
                continue;
            };
            let user_dir = join_platform(&org_dir, &user_name, is_win);
            let Ok(level3) = fs::read_dir(&user_dir) else {
                continue;
            };
            for sess in level3.flatten() {
                let Ok(sess_name) = sess.file_name().into_string() else {
                    continue;
                };
                if !sess_name.starts_with("local_") {
                    continue;
                }
                let claude_dir = join_platform(
                    &join_platform(&user_dir, &sess_name, is_win),
                    ".claude",
                    is_win,
                );
                let key = discovery_compare_key(&claude_dir, env);
                let proj_dir = join_platform(&claude_dir, "projects", is_win);
                let proj_key = discovery_compare_key(&proj_dir, env);
                if seen.contains(&key)
                    || exclude_keys.contains(&key)
                    || exclude_keys.contains(&proj_key)
                {
                    continue;
                }
                if !Path::new(&proj_dir).is_dir() {
                    continue;
                }
                seen.insert(key);
                out.push(claude_dir);
            }
        }
    }
    out
}

pub(super) fn added_config_dir<'a>(
    added: &'a [AddedAgentEntry],
    agent_id: &str,
) -> Option<&'a str> {
    added
        .iter()
        .find(|entry| entry.id == agent_id)
        .map(|entry| entry.config_dir.trim())
        .filter(|s| !s.is_empty())
}

pub(super) fn exclude_paths_for(
    agent_id: &str,
    parsed: &ParsedSettings,
    env: &ScanEnv,
) -> Vec<String> {
    if agent_id.contains('~') {
        return Vec::new();
    }
    let mut excluded = Vec::new();
    for slot in &parsed.readers {
        if slot.agent_id == agent_id || harness_of(&slot.agent_id) != agent_id {
            continue;
        }
        let chosen = added_config_dir(&parsed.added_agents, &slot.agent_id);
        let extra = parsed.custom_log_paths.get(&slot.agent_id);
        excluded.extend(reader_locations(
            &slot.agent_id,
            env,
            chosen,
            extra.map(Vec::as_slice),
            &[],
        ));
        if let Some(dir) = chosen {
            excluded.push(resolve_against_home(&env.home, dir, env.is_windows));
        }
    }
    excluded
}

/// Resolves the local log root paths for any reader in `LOG_READERS`.
pub(super) fn reader_locations(
    agent_id: &str,
    env: &ScanEnv,
    chosen_config_dir: Option<&str>,
    extra_paths: Option<&[String]>,
    exclude_paths: &[String],
) -> Vec<String> {
    let is_win = env.is_windows;
    let home = env.home.as_str();
    let harness = harness_of(agent_id);
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let chosen = chosen_config_dir
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| resolve_against_home(home, s, is_win));

    let env_dir = |var: &str| -> Option<String> {
        env.get(var).map(|v| resolve_against_home(home, v, is_win))
    };

    let mut exclude_keys = HashSet::new();
    for ex in exclude_paths {
        if !ex.trim().is_empty() {
            exclude_keys.insert(discovery_compare_key(ex, env));
        }
    }

    match harness {
        "claude-code" => {
            let default_dir = join_platform(home, ".claude", is_win);
            let primary_cfg = chosen
                .or_else(|| env_dir("CLAUDE_CONFIG_DIR"))
                .unwrap_or_else(|| default_dir.clone());
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&primary_cfg, "projects", is_win),
                is_win,
            );
            if agent_id == "claude-code" {
                let mut extra_homes = discover_extra_prefixed_homes(
                    &primary_cfg,
                    &default_dir,
                    env,
                    "claude",
                    |p| p.join("projects").is_dir(),
                    &["projects"],
                    &exclude_keys,
                );
                let desktop_homes =
                    discover_claude_desktop_homes(&primary_cfg, &extra_homes, env, &exclude_keys);
                extra_homes.extend(desktop_homes);
                for extra_home in extra_homes {
                    push_unique_path(
                        &mut out,
                        &mut seen,
                        join_platform(&extra_home, "projects", is_win),
                        is_win,
                    );
                }
            }
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if basename_platform(&resolved, is_win) == "projects" {
                    resolved
                } else {
                    let nested = join_platform(&resolved, "projects", is_win);
                    if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "codex" => {
            let default_dir = join_platform(home, ".codex", is_win);
            let primary_cfg = chosen
                .or_else(|| env_dir("CODEX_HOME"))
                .unwrap_or_else(|| default_dir.clone());
            let mut homes = vec![primary_cfg.clone()];
            if agent_id == "codex" {
                homes.extend(discover_extra_prefixed_homes(
                    &primary_cfg,
                    &default_dir,
                    env,
                    "codex",
                    |p| p.join("sessions").is_dir() || p.join("archived_sessions").is_dir(),
                    &["sessions", "archived_sessions"],
                    &exclude_keys,
                ));
            }
            let mut direct_dirs = Vec::new();
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let base = basename_platform(&resolved, is_win);
                if base == "sessions" || base == "archived_sessions" {
                    direct_dirs.push(resolved);
                } else {
                    homes.push(resolved);
                }
            }
            for h in homes {
                push_unique_path(
                    &mut out,
                    &mut seen,
                    join_platform(&h, "sessions", is_win),
                    is_win,
                );
                push_unique_path(
                    &mut out,
                    &mut seen,
                    join_platform(&h, "archived_sessions", is_win),
                    is_win,
                );
            }
            for d in direct_dirs {
                push_unique_path(&mut out, &mut seen, d, is_win);
            }
        }
        "opencode" | "kilo" => {
            let (folder, var, file) = if harness == "kilo" {
                ("kilo", "KILO_DB", "kilo.db")
            } else {
                ("opencode", "OPENCODE_DB", "opencode.db")
            };
            let has_chosen = chosen.is_some();
            let xdg = env_dir("XDG_DATA_HOME").unwrap_or_else(|| {
                join_platform(&join_platform(home, ".local", is_win), "share", is_win)
            });
            let data_dir = chosen.unwrap_or_else(|| join_platform(&xdg, folder, is_win));
            let db_name = if has_chosen {
                file
            } else {
                env.get(var).unwrap_or(file)
            };
            if db_name != ":memory:" {
                let primary = if is_absolute_path(db_name, is_win) {
                    normalize_separators(db_name, is_win)
                } else {
                    join_platform(&data_dir, db_name, is_win)
                };
                push_unique_path(&mut out, &mut seen, primary, is_win);
            }
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if resolved.ends_with(".db") || resolved.ends_with(".sqlite") {
                    resolved
                } else {
                    join_platform(&resolved, file, is_win)
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "pi" => {
            let primary = if let Some(dir) = env_dir("PI_CODING_AGENT_SESSION_DIR") {
                dir
            } else {
                let agent_dir = chosen
                    .or_else(|| env_dir("PI_CODING_AGENT_DIR"))
                    .unwrap_or_else(|| {
                        join_platform(&join_platform(home, ".pi", is_win), "agent", is_win)
                    });
                read_pi_settings_session_dir(&agent_dir, home, is_win)
                    .unwrap_or_else(|| join_platform(&agent_dir, "sessions", is_win))
            };
            push_unique_path(&mut out, &mut seen, primary, is_win);
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let nested = join_platform(&resolved, "sessions", is_win);
                let target = if basename_platform(&resolved, is_win) != "sessions"
                    && Path::new(&nested).exists()
                {
                    nested
                } else {
                    resolved
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "omp" => {
            let primary = if let Some(dir) = env_dir("PI_CODING_AGENT_SESSION_DIR") {
                dir
            } else if let Some(dir) = chosen.or_else(|| env_dir("OMP_CODING_AGENT_DIR")) {
                join_platform(&dir, "sessions", is_win)
            } else {
                join_platform(
                    &join_platform(&join_platform(home, ".omp", is_win), "agent", is_win),
                    "sessions",
                    is_win,
                )
            };
            push_unique_path(&mut out, &mut seen, primary, is_win);
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if basename_platform(&resolved, is_win) == "sessions" {
                    resolved
                } else {
                    let agent_sessions = join_platform(
                        &join_platform(&resolved, "agent", is_win),
                        "sessions",
                        is_win,
                    );
                    let direct_sessions = join_platform(&resolved, "sessions", is_win);
                    if Path::new(&agent_sessions).exists() {
                        agent_sessions
                    } else if Path::new(&direct_sessions).exists() {
                        direct_sessions
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "gemini" => {
            let base = chosen
                .or_else(|| {
                    env_dir("GEMINI_CLI_HOME").map(|h| join_platform(&h, ".gemini", is_win))
                })
                .unwrap_or_else(|| join_platform(home, ".gemini", is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "tmp", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let b = basename_platform(&resolved, is_win);
                let target = if b == "tmp" || b == "chats" {
                    resolved
                } else {
                    let direct = join_platform(&resolved, "tmp", is_win);
                    let nested =
                        join_platform(&join_platform(&resolved, ".gemini", is_win), "tmp", is_win);
                    if Path::new(&direct).exists() {
                        direct
                    } else if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "copilot" => {
            let base = chosen
                .or_else(|| env_dir("COPILOT_HOME"))
                .unwrap_or_else(|| join_platform(home, ".copilot", is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "session-state", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if basename_platform(&resolved, is_win) == "session-state" {
                    resolved
                } else {
                    let nested = join_platform(&resolved, "session-state", is_win);
                    if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "codebuddy" => {
            let base = chosen
                .or_else(|| env_dir("CODEBUDDY_CONFIG_DIR"))
                .unwrap_or_else(|| join_platform(home, ".codebuddy", is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "projects", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if basename_platform(&resolved, is_win) == "projects" {
                    resolved
                } else {
                    let nested = join_platform(&resolved, "projects", is_win);
                    if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "grok" => {
            let base = chosen
                .or_else(|| env_dir("GROK_HOME"))
                .unwrap_or_else(|| join_platform(home, ".grok", is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(
                    &join_platform(&base, "agent-host", is_win),
                    "sessions",
                    is_win,
                ),
                is_win,
            );
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "sessions", is_win),
                is_win,
            );
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "archived_sessions", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let name = basename_platform(&resolved, is_win);
                if name == "sessions" || name == "archived_sessions" {
                    push_unique_path(&mut out, &mut seen, resolved, is_win);
                } else {
                    push_unique_path(
                        &mut out,
                        &mut seen,
                        join_platform(
                            &join_platform(&resolved, "agent-host", is_win),
                            "sessions",
                            is_win,
                        ),
                        is_win,
                    );
                    push_unique_path(
                        &mut out,
                        &mut seen,
                        join_platform(&resolved, "sessions", is_win),
                        is_win,
                    );
                    push_unique_path(
                        &mut out,
                        &mut seen,
                        join_platform(&resolved, "archived_sessions", is_win),
                        is_win,
                    );
                    push_unique_path(&mut out, &mut seen, resolved, is_win);
                }
            }
        }
        "qoder" | "qoder-cn" => {
            let (var, default_name) = if harness == "qoder-cn" {
                ("QODERCN_CONFIG_DIR", ".qoder-cn")
            } else {
                ("QODER_CONFIG_DIR", ".qoder")
            };
            let base = chosen
                .or_else(|| env_dir(var))
                .unwrap_or_else(|| join_platform(home, default_name, is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "projects", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if basename_platform(&resolved, is_win) == "projects" {
                    resolved
                } else {
                    let nested = join_platform(&resolved, "projects", is_win);
                    if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "zcode" => {
            let base = chosen
                .or_else(|| env_dir("ZCODE_DATA_BASE_DIR"))
                .unwrap_or_else(|| home.to_owned());
            let zcode_dir = if basename_platform(&base, is_win) == ".zcode" {
                base
            } else {
                join_platform(&base, ".zcode", is_win)
            };
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(
                    &join_platform(&join_platform(&zcode_dir, "cli", is_win), "db", is_win),
                    "db.sqlite",
                    is_win,
                ),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if resolved.ends_with(".sqlite") || resolved.ends_with(".db") {
                    resolved
                } else {
                    match basename_platform(&resolved, is_win) {
                        "db" => join_platform(&resolved, "db.sqlite", is_win),
                        "cli" => join_platform(
                            &join_platform(&resolved, "db", is_win),
                            "db.sqlite",
                            is_win,
                        ),
                        ".zcode" => join_platform(
                            &join_platform(&join_platform(&resolved, "cli", is_win), "db", is_win),
                            "db.sqlite",
                            is_win,
                        ),
                        _ => join_platform(
                            &join_platform(
                                &join_platform(
                                    &join_platform(&resolved, ".zcode", is_win),
                                    "cli",
                                    is_win,
                                ),
                                "db",
                                is_win,
                            ),
                            "db.sqlite",
                            is_win,
                        ),
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "devin" => {
            let data = if is_win {
                env_dir("APPDATA").unwrap_or_else(|| {
                    join_platform(&join_platform(home, "AppData", is_win), "Roaming", is_win)
                })
            } else {
                env_dir("XDG_DATA_HOME").unwrap_or_else(|| {
                    join_platform(&join_platform(home, ".local", is_win), "share", is_win)
                })
            };
            let base = chosen.unwrap_or_else(|| {
                join_platform(&join_platform(&data, "devin", is_win), "cli", is_win)
            });
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "sessions.db", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if resolved.ends_with(".db") || resolved.ends_with(".sqlite") {
                    resolved
                } else {
                    join_platform(&resolved, "sessions.db", is_win)
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "mistral-vibe" => {
            let primary = if let Some(save_dir) = env_dir("VIBE_SESSION_LOGGING__SAVE_DIR") {
                save_dir
            } else {
                let base = chosen
                    .or_else(|| env_dir("VIBE_HOME"))
                    .unwrap_or_else(|| join_platform(home, ".vibe", is_win));
                join_platform(&join_platform(&base, "logs", is_win), "session", is_win)
            };
            push_unique_path(&mut out, &mut seen, primary, is_win);
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let nested =
                    join_platform(&join_platform(&resolved, "logs", is_win), "session", is_win);
                let target = if Path::new(&nested).exists() {
                    nested
                } else {
                    resolved
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "antigravity" => {
            let base = env_dir("ANTIGRAVITY_GEMINI_DIR")
                .unwrap_or_else(|| join_platform(home, ".gemini", is_win));
            let mut roots = Vec::new();
            for sub in [
                "antigravity-cli",
                "antigravity",
                "antigravity-ide",
                "antigravity-idea",
            ] {
                roots.push(join_platform(&base, sub, is_win));
            }
            if let Some(extra_json) = env.get("KETTU_ANTIGRAVITY_EXTRA_HOMES")
                && let Ok(serde_json::Value::Array(items)) =
                    serde_json::from_str::<serde_json::Value>(extra_json)
            {
                for item in items {
                    let extra_home = item
                        .as_str()
                        .or_else(|| item.as_object().and_then(|o| o.get("home")?.as_str()))
                        .map(str::trim)
                        .filter(|s| !s.is_empty());
                    if let Some(eh) = extra_home {
                        let extra_base = join_platform(
                            &resolve_against_home(home, eh, is_win),
                            ".gemini",
                            is_win,
                        );
                        for sub in [
                            "antigravity-cli",
                            "antigravity",
                            "antigravity-ide",
                            "antigravity-idea",
                        ] {
                            roots.push(join_platform(&extra_base, sub, is_win));
                        }
                    }
                }
            }
            let t3_home =
                env_dir("T3CODE_HOME").unwrap_or_else(|| join_platform(home, ".t3", is_win));
            let t3_agy_root = join_platform(
                &join_platform(
                    &join_platform(&t3_home, "userdata", is_win),
                    "providers",
                    is_win,
                ),
                "antigravity",
                is_win,
            );
            if let Ok(entries) = fs::read_dir(&t3_agy_root) {
                for entry in entries.flatten() {
                    if let Ok(ft) = entry.file_type()
                        && (ft.is_dir() || ft.is_symlink())
                    {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        let cand = join_platform(
                            &join_platform(&t3_agy_root, &name, is_win),
                            "antigravity-acp",
                            is_win,
                        );
                        if Path::new(&cand).exists() {
                            roots.push(cand);
                        }
                    }
                }
            }
            for raw in extra_paths.unwrap_or(&[]) {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let resolved = resolve_against_home(home, trimmed, is_win);
                let b = basename_platform(&resolved, is_win).to_ascii_lowercase();
                if b == "conversations" || b == "brain" {
                    roots.push(dirname_platform(&resolved, is_win));
                } else {
                    roots.push(resolved);
                }
            }
            let mut existing = Vec::new();
            let mut existing_seen = HashSet::new();
            for root in roots {
                let conv = join_platform(&root, "conversations", is_win);
                if Path::new(&conv).exists() {
                    push_unique_path(&mut existing, &mut existing_seen, conv, is_win);
                }
            }
            if existing.is_empty() {
                push_unique_path(
                    &mut out,
                    &mut seen,
                    join_platform(
                        &join_platform(&base, "antigravity-cli", is_win),
                        "conversations",
                        is_win,
                    ),
                    is_win,
                );
                push_unique_path(
                    &mut out,
                    &mut seen,
                    join_platform(
                        &join_platform(&base, "antigravity", is_win),
                        "conversations",
                        is_win,
                    ),
                    is_win,
                );
            } else {
                for dir in existing {
                    push_unique_path(&mut out, &mut seen, dir, is_win);
                }
            }
        }
        "deepseek" => {
            let base = chosen
                .or_else(|| env_dir("DSH_HOME"))
                .unwrap_or_else(|| join_platform(home, ".dsh", is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "sessions", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if basename_platform(&resolved, is_win) == "sessions" {
                    resolved
                } else {
                    let nested = join_platform(&resolved, "sessions", is_win);
                    if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "kimi" => {
            let has_chosen = chosen.is_some();
            let base = chosen
                .or_else(|| env_dir("KIMI_CODE_HOME"))
                .unwrap_or_else(|| join_platform(home, ".kimi-code", is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&base, "sessions", is_win),
                is_win,
            );
            if !has_chosen && env.get("KIMI_CODE_HOME").is_none() {
                let legacy =
                    join_platform(&join_platform(home, ".kimi", is_win), "sessions", is_win);
                if Path::new(&legacy).exists() {
                    push_unique_path(&mut out, &mut seen, legacy, is_win);
                }
            }
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if basename_platform(&resolved, is_win) == "sessions" {
                    resolved
                } else {
                    let nested = join_platform(&resolved, "sessions", is_win);
                    if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "minimax" => {
            let base = chosen
                .or_else(|| env_dir("MINIMAX_DATA_DIR"))
                .unwrap_or_else(|| join_platform(home, ".minimax", is_win));
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(
                    &join_platform(&join_platform(&base, "v2", is_win), "sqlite", is_win),
                    "runtime-state.sqlite",
                    is_win,
                ),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if resolved.ends_with(".sqlite") || resolved.ends_with(".db") {
                    resolved
                } else {
                    let v2 = join_platform(
                        &join_platform(&join_platform(&resolved, "v2", is_win), "sqlite", is_win),
                        "runtime-state.sqlite",
                        is_win,
                    );
                    let sqlite_dir = join_platform(
                        &join_platform(&resolved, "sqlite", is_win),
                        "runtime-state.sqlite",
                        is_win,
                    );
                    if Path::new(&v2).exists() {
                        v2
                    } else if Path::new(&sqlite_dir).exists() {
                        sqlite_dir
                    } else {
                        join_platform(&resolved, "runtime-state.sqlite", is_win)
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "cline" => {
            let has_chosen = chosen.is_some();
            let base = chosen
                .or_else(|| env_dir("CLINE_DIR"))
                .unwrap_or_else(|| join_platform(home, ".cline", is_win));
            let data_dir = if has_chosen {
                join_platform(&base, "data", is_win)
            } else {
                env_dir("CLINE_DATA_DIR").unwrap_or_else(|| join_platform(&base, "data", is_win))
            };
            let sessions = if has_chosen {
                join_platform(&data_dir, "sessions", is_win)
            } else {
                env_dir("CLINE_SESSION_DATA_DIR")
                    .unwrap_or_else(|| join_platform(&data_dir, "sessions", is_win))
            };
            let tasks = join_platform(&data_dir, "tasks", is_win);
            push_unique_path(&mut out, &mut seen, sessions, is_win);
            push_unique_path(&mut out, &mut seen, tasks, is_win);
            for raw in extra_paths.unwrap_or(&[]) {
                for target in expand_cline_extra_root(raw, home, is_win) {
                    push_unique_path(&mut out, &mut seen, target, is_win);
                }
            }
        }
        "qwen" => {
            let has_chosen = chosen.is_some();
            let global = chosen
                .or_else(|| env_dir("QWEN_HOME"))
                .unwrap_or_else(|| join_platform(home, ".qwen", is_win));
            let runtime = if has_chosen {
                global.clone()
            } else {
                env_dir("QWEN_RUNTIME_DIR").unwrap_or_else(|| global.clone())
            };
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&runtime, "projects", is_win),
                is_win,
            );
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(&global, "projects", is_win),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let b = basename_platform(&resolved, is_win);
                let target = if matches!(b, "projects" | "chats" | "archive") {
                    resolved
                } else {
                    let nested = join_platform(&resolved, "projects", is_win);
                    if Path::new(&nested).exists() {
                        nested
                    } else {
                        resolved
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "goose" => {
            let data = if let Some(raw_root) = env.get("GOOSE_PATH_ROOT")
                && is_absolute_path(raw_root, is_win)
            {
                join_platform(&normalize_separators(raw_root, is_win), "data", is_win)
            } else if is_win {
                let appdata = env_dir("APPDATA").unwrap_or_else(|| {
                    join_platform(&join_platform(home, "AppData", is_win), "Roaming", is_win)
                });
                join_platform(
                    &join_platform(&join_platform(&appdata, "Block", is_win), "goose", is_win),
                    "data",
                    is_win,
                )
            } else {
                let xdg = env
                    .get("XDG_DATA_HOME")
                    .filter(|v| is_absolute_path(v, false))
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        join_platform(&join_platform(home, ".local", false), "share", false)
                    });
                join_platform(&xdg, "goose", false)
            };
            let base = chosen.unwrap_or(data);
            push_unique_path(
                &mut out,
                &mut seen,
                join_platform(
                    &join_platform(&base, "sessions", is_win),
                    "sessions.db",
                    is_win,
                ),
                is_win,
            );
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                let target = if resolved.ends_with(".db") || resolved.ends_with(".sqlite") {
                    resolved
                } else {
                    let s1 = join_platform(
                        &join_platform(&resolved, "sessions", is_win),
                        "sessions.db",
                        is_win,
                    );
                    let s2 = join_platform(
                        &join_platform(
                            &join_platform(&resolved, "data", is_win),
                            "sessions",
                            is_win,
                        ),
                        "sessions.db",
                        is_win,
                    );
                    if Path::new(&s1).exists() {
                        s1
                    } else if Path::new(&s2).exists() {
                        s2
                    } else {
                        join_platform(&resolved, "sessions.db", is_win)
                    }
                };
                push_unique_path(&mut out, &mut seen, target, is_win);
            }
        }
        "hermes" => {
            let mut homes = Vec::new();
            if let Some(dir) = chosen {
                homes.push(dir);
            } else if let Some(dir) =
                env_dir("HERMES_HOME").or_else(|| env_dir("HERMES_CONFIG_DIR"))
            {
                homes.push(dir);
            } else {
                homes.push(join_platform(home, ".hermes", is_win));
                if is_win {
                    let local = env_dir("LOCALAPPDATA").unwrap_or_else(|| {
                        join_platform(&join_platform(home, "AppData", true), "Local", true)
                    });
                    homes.push(join_platform(&local, "hermes", true));
                }
            }
            let mut direct_files = Vec::new();
            for raw in extra_paths.unwrap_or(&[]) {
                let resolved = resolve_against_home(home, raw, is_win);
                if resolved.ends_with(".db") || resolved.ends_with(".sqlite") {
                    direct_files.push(resolved);
                } else {
                    homes.push(resolved);
                }
            }
            for folder in homes {
                push_unique_path(
                    &mut out,
                    &mut seen,
                    join_platform(&folder, "state.db", is_win),
                    is_win,
                );
                let profiles_dir = join_platform(&folder, "profiles", is_win);
                if let Ok(entries) = fs::read_dir(&profiles_dir) {
                    for entry in entries.flatten() {
                        let Ok(ft) = entry.file_type() else {
                            continue;
                        };
                        if !ft.is_dir() && !ft.is_symlink() {
                            continue;
                        }
                        let Ok(name) = entry.file_name().into_string() else {
                            continue;
                        };
                        if name.starts_with('.') {
                            continue;
                        }
                        push_unique_path(
                            &mut out,
                            &mut seen,
                            join_platform(
                                &join_platform(&profiles_dir, &name, is_win),
                                "state.db",
                                is_win,
                            ),
                            is_win,
                        );
                    }
                }
            }
            for file in direct_files {
                push_unique_path(&mut out, &mut seen, file, is_win);
            }
        }
        _ => {}
    }

    out
}

fn expand_cline_extra_root(raw: &str, home: &str, is_win: bool) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let resolved = resolve_against_home(home, trimmed, is_win);
    let base = basename_platform(&resolved, is_win);
    if base == "sessions" || base == "tasks" {
        return vec![resolved];
    }
    for parent in [resolved.clone(), join_platform(&resolved, "data", is_win)] {
        let mut found = Vec::new();
        for name in ["sessions", "tasks"] {
            let child = join_platform(&parent, name, is_win);
            if Path::new(&child).exists() {
                found.push(child);
            }
        }
        if !found.is_empty() {
            return found;
        }
    }
    vec![resolved]
}

fn read_pi_settings_session_dir(agent_dir: &str, home: &str, is_win: bool) -> Option<String> {
    let settings_path = PathBuf::from(agent_dir).join("settings.json");
    let meta = fs::metadata(&settings_path).ok()?;
    if !meta.is_file() || meta.len() > 256 * 1024 {
        return None;
    }
    let bytes = fs::read(&settings_path).ok()?;
    let val: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let raw = val.get("sessionDir")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    Some(resolve_against_home(home, raw, is_win))
}
