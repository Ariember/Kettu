//! Read-only profile metadata for `desktop::usage::service`:
//! - `state/projects.json` and `state/sessions.json` for `is_scratch`, `worktree_project`,
//!   and registered project lookup
//! - `state/agents.json` and `state/agent-providers.json` for persisted cached plan cards
//!   (never inventing live network limits), agent display names, and `unreportedAgents`
//! - `sort_agent_ids` matching `src/shared/agents.ts`

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::prefs::has_forbidden_chars;
use super::{ParsedSettings, harness_of, is_real_agent, is_symlink_or_reparse};

const HOST_IS_WINDOWS: bool = cfg!(windows);
const MAX_PROJECTS_JSON_BYTES: u64 = 8 * 1024 * 1024;
const MAX_SESSIONS_JSON_BYTES: u64 = 32 * 1024 * 1024;
const MAX_AGENTS_JSON_BYTES: u64 = 16 * 1024 * 1024;

// Canonical harness display order and default names matching `src/shared/agents.ts`.
const HARNESS_INFO: &[(&str, &str)] = &[
    ("claude-code", "Claude Code"),
    ("codex", "Codex"),
    ("opencode", "OpenCode"),
    ("pi", "Pi"),
    ("auggie", "Auggie CLI"),
    ("codebuddy", "Codebuddy Code"),
    ("deepagents", "DeepAgents"),
    ("dimcode", "DimCode"),
    ("dirac", "Dirac"),
    ("glm", "GLM Agent"),
    ("nova", "Nova CLI"),
    ("qoder", "Qoder"),
    ("qoder-cn", "Qoder CN"),
    ("sigit", "Sigit"),
    ("agoragentic", "Agoragentic"),
    ("autohand", "Autohand"),
    ("antigravity", "Google Antigravity"),
    ("gemini", "Gemini CLI"),
    ("copilot", "GitHub Copilot"),
    ("qwen", "Qwen Code"),
    ("grok", "Grok CLI"),
    ("cline", "Cline"),
    ("droid", "Factory Droid"),
    ("bob", "Bob"),
    ("minimax", "MiniMax"),
    ("cursor", "Cursor"),
    ("kimi", "Kimi Code"),
    ("amp", "Amp"),
    ("goose", "Goose"),
    ("kilo", "Kilo Code"),
    ("omp", "Oh My Pi"),
    ("hermes", "Hermes"),
    ("muse", "Muse"),
    ("codewhale", "CodeWhale"),
    ("deepseek", "DeepSeek Harness"),
    ("harn", "Harn"),
    ("kimchi", "Kimchi"),
    ("devin", "Devin"),
    ("cortex-code", "Cortex Code"),
    ("corust-agent", "Corust"),
    ("crow-cli", "Crow"),
    ("junie", "Junie"),
    ("mistral-vibe", "Mistral Vibe"),
    ("poolside", "Poolside"),
    ("stakpak", "Stakpak"),
    ("vtcode", "VT Code"),
    ("fast-agent", "Fast Agent"),
    ("minion", "Minion"),
    ("zcode", "ZCode"),
    ("kiro", "Kiro"),
    ("trae", "Trae"),
    ("deveco", "DevEco Code"),
    ("doubao", "Doubao CLI"),
    ("gitlab-duo", "GitLab Duo"),
    ("external", "External"),
    ("fake-agent", "Fake"),
];

pub(super) fn default_harness_name(harness_id: &str) -> Option<&'static str> {
    HARNESS_INFO
        .iter()
        .find(|&&(id, _)| id == harness_id)
        .map(|&(_, name)| name)
}

fn harness_rank(harness: &str) -> usize {
    HARNESS_INFO
        .iter()
        .position(|&(id, _)| id == harness)
        .unwrap_or(HARNESS_INFO.len())
}

/// Sorts agent ids matching `sortAgentIds` in `src/shared/agents.ts`.
pub(super) fn sort_agent_ids(ids: &mut [String], preferred_order: &[String]) {
    ids.sort_by(|a, b| {
        let ra = preferred_order.iter().position(|x| x == a);
        let rb = preferred_order.iter().position(|x| x == b);
        match (ra, rb) {
            (Some(ia), Some(ib)) => ia.cmp(&ib),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => harness_rank(harness_of(a))
                .cmp(&harness_rank(harness_of(b)))
                .then_with(|| a.contains('~').cmp(&b.contains('~')))
                .then_with(|| a.cmp(b)),
        }
    });
}

// ---------------------------------------------------------------------------
// Wire types for plan cards (persisted cache projection only, never fabricated)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePlanAmount {
    pub(super) used: f64,
    pub(super) total: f64,
    pub(super) unit: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePlanBalance {
    pub(super) label: String,
    pub(super) amount: f64,
    pub(super) currency: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePlanLimit {
    pub(super) window: String,
    pub(super) label: String,
    pub(super) state: String,
    pub(super) used_percent: f64,
    pub(super) resets_at: Option<i64>,
    pub(super) observed_at: i64,
    pub(super) pool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) amount: Option<WirePlanAmount>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) models: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) extra_usage: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WirePlanCard {
    pub(super) id: String,
    pub(super) agent_id: String,
    pub(super) harness_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) agent_name: Option<String>,
    pub(super) name: String,
    pub(super) tier: Option<String>,
    pub(super) limits: Vec<WirePlanLimit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) balances: Vec<WirePlanBalance>,
}

// ---------------------------------------------------------------------------
// Sanitization and plan-window helpers (parity with `live-usage.ts` & `plan-limits.ts`)
// ---------------------------------------------------------------------------

pub(super) fn safe_display_label(value: &str, max_len: usize) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.encode_utf16().count() > max_len {
        return None;
    }
    if trimmed.contains('@') || trimmed.contains("://") || has_forbidden_chars(trimmed) {
        return None;
    }
    Some(trimmed.to_owned())
}

const SEPARATOR: &str = " \u{00b7} ";

struct WindowParts {
    kind: Option<&'static str>,
    count: Option<u64>,
    scope: Option<String>,
}

fn length_of_window(id: &str) -> Option<(&'static str, Option<u64>)> {
    match id {
        "five_hour" | "rolling" => return Some(("five_hour", None)),
        "seven_day" | "weekly" => return Some(("seven_day", None)),
        "daily" | "1_day" => return Some(("daily", None)),
        "monthly" => return Some(("monthly", None)),
        "annual" => return Some(("annual", None)),
        _ => {}
    }
    let (digits, unit) = id.split_once('_')?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let count: u64 = digits.parse().ok()?;
    let kind = match unit {
        "minute" => "minutes",
        "hour" => "hours",
        "day" => "days",
        _ => return None,
    };
    Some((kind, Some(count)))
}

fn other_kind_of(id: &str) -> Option<&'static str> {
    match id {
        "overage" => Some("overage"),
        "auto" => Some("auto"),
        "other_models" => Some("other_models"),
        "on_demand" => Some("on_demand"),
        "budget" => Some("budget"),
        "tool_calls" => Some("tool_calls"),
        "usage" | "glm" => Some("usage"),
        "unlimited" => Some("unlimited"),
        "resource_pack" => Some("resource_pack"),
        "org_resource_pack" => Some("org_resource_pack"),
        _ => None,
    }
}

fn other_prefix_kind(id: &str) -> Option<&'static str> {
    if id.starts_with("budget_") {
        Some("budget")
    } else if id.starts_with("tokens_") {
        Some("tokens")
    } else if id.starts_with("usage_") || id.starts_with("glm_") || id.starts_with("kimi_") {
        Some("usage")
    } else {
        None
    }
}

fn suffix_window_id(id: &str) -> Option<&str> {
    const FIXED: &[&str] = &[
        "_five_hour",
        "_seven_day",
        "_monthly",
        "_annual",
        "_budget",
        "_usage",
        "_unlimited",
        "_org_resource_pack",
        "_resource_pack",
    ];
    for &suf in FIXED {
        if id.ends_with(suf) {
            return Some(&suf[1..]);
        }
    }
    for unit in ["_minute", "_hour", "_day"] {
        if let Some(before_unit) = id.strip_suffix(unit)
            && let Some(sep) = before_unit.rfind('_')
        {
            let digits = &before_unit[sep + 1..];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return Some(&id[sep + 1..]);
            }
        }
    }
    None
}

fn window_parts(window: &str, label: &str) -> WindowParts {
    let (id, lbl) = if let Some((_, after_colon)) = window.split_once(':') {
        let stripped_label = label
            .split_once(SEPARATOR)
            .map(|(_, rest)| rest)
            .unwrap_or(label);
        (after_colon, stripped_label)
    } else {
        (window, label)
    };
    let named = lbl.split_once(SEPARATOR).map(|(_, rest)| rest);

    if let Some((kind, count)) = length_of_window(id) {
        return WindowParts {
            kind: Some(kind),
            count,
            scope: None,
        };
    }

    if let Some((kind, rest)) = id
        .strip_prefix("five_hour_")
        .map(|r| ("five_hour", r))
        .or_else(|| id.strip_prefix("seven_day_").map(|r| ("seven_day", r)))
    {
        let scope = named
            .map(str::to_owned)
            .or_else(|| {
                lbl.strip_prefix("Weekly ")
                    .or_else(|| lbl.strip_prefix("5-hour "))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| {
                rest.split('_')
                    .map(|word| {
                        let mut chars = word.chars();
                        match chars.next() {
                            Some(first) => {
                                let mut s = first.to_uppercase().to_string();
                                s.push_str(chars.as_str());
                                s
                            }
                            None => String::new(),
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            });
        return WindowParts {
            kind: Some(kind),
            count: None,
            scope: Some(scope),
        };
    }

    if let (Some(ending), Some(scope_name)) = (suffix_window_id(id), named) {
        if let Some((kind, count)) = length_of_window(ending) {
            return WindowParts {
                kind: Some(kind),
                count,
                scope: Some(scope_name.to_owned()),
            };
        }
        if let Some(kind) = other_kind_of(ending) {
            return WindowParts {
                kind: Some(kind),
                count: None,
                scope: Some(scope_name.to_owned()),
            };
        }
    }

    let other = other_kind_of(id).or_else(|| other_prefix_kind(id));
    WindowParts {
        kind: other,
        count: None,
        scope: None,
    }
}

fn format_plan_pool_title(name: &str) -> String {
    let collapsed = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    let words: Vec<&str> = collapsed.split(' ').collect();
    let base_words = if words.len() > 1
        && words
            .last()
            .is_some_and(|w| w.eq_ignore_ascii_case("model") || w.eq_ignore_ascii_case("models"))
    {
        &words[..words.len() - 1]
    } else {
        &words[..]
    };
    base_words
        .iter()
        .map(|&w| {
            if w.eq_ignore_ascii_case("and") {
                "&"
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn with_pools(mut limits: Vec<WirePlanLimit>) -> Vec<WirePlanLimit> {
    if limits.len() < 2 {
        return limits;
    }
    let mut has_scoped_five_hour = false;
    let mut pool_keys: HashSet<String> = HashSet::new();
    let mut titles: Vec<String> = Vec::with_capacity(limits.len());
    for limit in &limits {
        let scoped = if limit.window.starts_with("five_hour_") {
            Some("five_hour")
        } else if limit.window.starts_with("seven_day_") {
            Some("seven_day")
        } else {
            None
        };
        let Some(scoped_win) = scoped else {
            return limits;
        };
        if scoped_win == "five_hour" {
            has_scoped_five_hour = true;
        }
        let model = limit.scope.as_deref().unwrap_or(&limit.label).trim();
        if model.is_empty() {
            return limits;
        }
        let title = format_plan_pool_title(model);
        pool_keys.insert(title.to_lowercase());
        titles.push(title);
    }
    if !has_scoped_five_hour || pool_keys.len() < 2 {
        return limits;
    }
    for (limit, title) in limits.iter_mut().zip(titles) {
        limit.pool = Some(title);
    }
    limits
}

fn window_sort_rank(window: &str) -> u8 {
    if window == "five_hour" || window == "rolling" {
        0
    } else if window == "seven_day" || window == "weekly" {
        1
    } else if window.starts_with("five_hour_") {
        2
    } else if window.starts_with("seven_day_") {
        3
    } else if window == "monthly" {
        4
    } else if window == "annual" {
        5
    } else {
        6
    }
}

// ---------------------------------------------------------------------------
// Path normalization, scratch recognition, and worktree mapping
// ---------------------------------------------------------------------------

pub(super) fn is_absolute_path(path: &str, is_windows: bool) -> bool {
    if is_windows {
        let bytes = path.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return true;
        }
        (path.starts_with("\\\\") || path.starts_with("//")) && path.len() > 2
    } else {
        path.starts_with('/')
    }
}

fn strip_windows_prefix(value: &str) -> String {
    if let Some(rest) = value.strip_prefix("\\\\?\\UNC\\") {
        format!("\\\\{rest}")
    } else if let Some(rest) = value.strip_prefix("\\\\?\\") {
        rest.to_owned()
    } else {
        value.to_owned()
    }
}

pub(super) fn path_key(path: &str, is_windows: bool) -> String {
    if is_windows {
        let stripped = strip_windows_prefix(path).replace('/', "\\");
        let mut trimmed = stripped.as_str();
        while trimmed.len() > 3 && trimmed.ends_with('\\') {
            trimmed = &trimmed[..trimmed.len() - 1];
        }
        trimmed.to_lowercase()
    } else {
        let mut trimmed = path;
        while trimmed.len() > 1 && trimmed.ends_with('/') {
            trimmed = &trimmed[..trimmed.len() - 1];
        }
        trimmed.to_owned()
    }
}

fn key_prefix(root_key: &str, sep: char) -> String {
    if root_key.ends_with(sep) {
        root_key.to_owned()
    } else {
        format!("{root_key}{sep}")
    }
}

fn is_key_inside(child_key: &str, parent_key: &str, sep: char) -> bool {
    let prefix = key_prefix(parent_key, sep);
    child_key.starts_with(&prefix) && child_key.len() > prefix.len()
}

fn resolve_root_variants(path: &Path, is_windows: bool) -> Vec<String> {
    let mut keys = Vec::new();
    if let Some(raw) = path.to_str() {
        let k = path_key(raw, is_windows);
        if !k.is_empty() {
            keys.push(k);
        }
    }
    if let Ok(canon) = fs::canonicalize(path)
        && let Some(s) = canon.to_str()
    {
        let k = path_key(s, is_windows);
        if !k.is_empty() && !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

/// Matches `^scratch-\d{4}-\d{2}-\d{2}-[0-9a-f]{6}$`.
fn is_scratch_subdir_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() == 25
        && &b[0..8] == b"scratch-"
        && b[8..12].iter().all(u8::is_ascii_digit)
        && b[12] == b'-'
        && b[13..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'-'
        && b[16..18].iter().all(u8::is_ascii_digit)
        && b[18] == b'-'
        && b[19..25]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

fn is_scratch_subdir_path(key: &str, is_windows: bool) -> bool {
    let sep = if is_windows { '\\' } else { '/' };
    let last = key.rsplit(sep).next().unwrap_or("");
    is_scratch_subdir_name(last)
}

fn is_in_bots_root(folder: &str, bot_root_key: &str, is_windows: bool) -> bool {
    let sep = if is_windows { '\\' } else { '/' };
    let key = path_key(folder, is_windows);
    key == bot_root_key || is_key_inside(&key, bot_root_key, sep)
}

// ---------------------------------------------------------------------------
// Bounded safe state-file reader (symlink/reparse safe)
// ---------------------------------------------------------------------------

fn read_safe_state_bytes(
    profile: &Path,
    filename: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, &'static str> {
    if profile.as_os_str().is_empty() {
        return Err("invalid_request");
    }
    match fs::symlink_metadata(profile) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_dir() {
                return Err("request_failed");
            }
        }
    }
    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_dir() {
                return Err("request_failed");
            }
        }
    }
    let file_path: PathBuf = state_dir.join(filename);
    let meta = match fs::symlink_metadata(&file_path) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_file() || meta.len() > max_bytes {
                return Err("request_failed");
            }
            meta
        }
    };
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(&file_path).map_err(|_| "request_failed")?;
    let opened_meta = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&opened_meta) {
        return Err("operation_restricted");
    }
    if !opened_meta.is_file() {
        return Err("request_failed");
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(65_536));
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() as u64 > max_bytes {
        return Err("request_failed");
    }
    Ok(Some(buf))
}

// ---------------------------------------------------------------------------
// Minimal typed deserializers for state/projects.json & state/sessions.json
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RawProjectsFile {
    version: u64,
    #[serde(default)]
    projects: Vec<RawProjectEntry>,
}

#[derive(Deserialize)]
struct RawProjectEntry {
    path: String,
    #[serde(default)]
    folders: Vec<String>,
}

#[derive(Deserialize)]
struct RawSessionsFile {
    version: u64,
    #[serde(default)]
    sessions: Vec<RawSessionEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSessionEntry {
    #[serde(default)]
    project_path: String,
    #[serde(default)]
    scratch: bool,
    #[serde(default)]
    worktree: Option<RawWorktree>,
}

#[derive(Deserialize)]
struct RawWorktree {
    #[serde(default)]
    path: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    repositories: Option<Vec<RawWorktreeRepo>>,
}

#[derive(Deserialize)]
struct RawWorktreeRepo {
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
struct RawAgentProvidersFile {
    version: u64,
    #[serde(default)]
    agents: HashMap<String, RawAgentProviderEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawAgentProviderEntry {
    #[serde(default)]
    official_disabled: bool,
}

// ---------------------------------------------------------------------------
// Loaded profile metadata for usage `load`
// ---------------------------------------------------------------------------

struct CachedProviderLimits {
    id: String,
    name: Option<String>,
    limits: Vec<WirePlanLimit>,
    balances: Vec<WirePlanBalance>,
}

struct CachedAgentInfo {
    account_kind: Option<String>,
    account_label: Option<String>,
    account_tier: Option<String>,
    limits: Vec<WirePlanLimit>,
    balances: Vec<WirePlanBalance>,
    providers: Vec<CachedProviderLimits>,
    reports_limits: Option<bool>,
}

pub(super) struct ProfileMeta {
    is_windows: bool,
    default_scratch_roots: Vec<String>,
    custom_scratch_roots: Vec<String>,
    direct_custom_root: bool,
    known_isolated: HashSet<String>,
    known_direct: HashSet<String>,
    registered_project_keys: HashSet<String>,
    registered_project_by_key: HashMap<String, String>,
    worktree_exact: HashMap<String, String>,
    worktree_prefixes: Vec<(String, String)>,
    agent_names: BTreeMap<String, String>,
    limits: Vec<WirePlanCard>,
    unreported_candidates: HashSet<String>,
}

impl ProfileMeta {
    pub(super) fn load(profile: &Path, parsed: &ParsedSettings) -> Result<Self, &'static str> {
        let is_windows = HOST_IS_WINDOWS;
        let default_scratch_roots = resolve_root_variants(&profile.join("scratch"), is_windows);
        let bot_roots = resolve_root_variants(&profile.join("bots"), is_windows);

        let custom_scratch_roots = parsed
            .scratch_root
            .as_deref()
            .filter(|r| is_absolute_path(r, is_windows))
            .map(|r| resolve_root_variants(Path::new(r), is_windows))
            .unwrap_or_default();
        let direct_custom_root =
            !custom_scratch_roots.is_empty() && !parsed.scratch_session_subdirs;

        let mut registered_project_keys = HashSet::new();
        let mut registered_project_by_key = HashMap::new();
        if let Some(bytes) =
            read_safe_state_bytes(profile, "projects.json", MAX_PROJECTS_JSON_BYTES)?
        {
            let file: RawProjectsFile =
                serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            if file.version != 1 {
                return Err("request_failed");
            }
            for entry in file.projects {
                if entry.path.is_empty() || has_forbidden_chars(&entry.path) {
                    continue;
                }
                let pkey = path_key(&entry.path, is_windows);
                registered_project_keys.insert(pkey.clone());
                registered_project_by_key
                    .entry(pkey)
                    .or_insert_with(|| entry.path.clone());
                for folder in entry.folders {
                    if !folder.is_empty() && !has_forbidden_chars(&folder) {
                        registered_project_keys.insert(path_key(&folder, is_windows));
                    }
                }
            }
        }

        let mut known_isolated = HashSet::new();
        let mut known_direct = HashSet::new();
        let mut worktree_exact = HashMap::new();
        let mut worktree_prefixes = Vec::new();
        if let Some(bytes) =
            read_safe_state_bytes(profile, "sessions.json", MAX_SESSIONS_JSON_BYTES)?
        {
            let file: RawSessionsFile =
                serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            if file.version != 1 {
                return Err("request_failed");
            }
            for s in file.sessions {
                if s.scratch
                    && !s.project_path.is_empty()
                    && !bot_roots
                        .iter()
                        .any(|root| is_in_bots_root(&s.project_path, root, is_windows))
                {
                    let key = path_key(&s.project_path, is_windows);
                    let is_direct_match = direct_custom_root && custom_scratch_roots.contains(&key);
                    if is_scratch_subdir_path(&key, is_windows) && !is_direct_match {
                        known_isolated.insert(key);
                    } else {
                        known_direct.insert(key);
                    }
                }
                if let Some(wt) = s.worktree
                    && !wt.path.is_empty()
                    && !s.project_path.is_empty()
                {
                    let wt_key = path_key(&wt.path, is_windows);
                    worktree_exact
                        .entry(wt_key.clone())
                        .or_insert_with(|| s.project_path.clone());
                    if let Some(cwd) = wt.cwd.as_deref()
                        && !cwd.is_empty()
                    {
                        worktree_exact
                            .entry(path_key(cwd, is_windows))
                            .or_insert_with(|| s.project_path.clone());
                    }
                    if let Some(repos) = wt.repositories
                        && !repos.is_empty()
                    {
                        worktree_prefixes.push((wt_key, s.project_path.clone()));
                        for repo in repos {
                            if !repo.path.is_empty() {
                                let rkey = path_key(&repo.path, is_windows);
                                worktree_exact
                                    .entry(rkey.clone())
                                    .or_insert_with(|| s.project_path.clone());
                                worktree_prefixes.push((rkey, s.project_path.clone()));
                            }
                        }
                    }
                }
            }
        }

        let mut official_disabled: HashSet<String> = HashSet::new();
        if let Some(bytes) =
            read_safe_state_bytes(profile, "agent-providers.json", MAX_AGENTS_JSON_BYTES)?
        {
            let file: RawAgentProvidersFile =
                serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
            if file.version != 1 {
                return Err("request_failed");
            }
            for (id, entry) in file.agents {
                if entry.official_disabled {
                    official_disabled.insert(id);
                }
            }
        }

        let cached_agents = load_cached_agents(profile)?;
        let (agent_names, limits, unreported_candidates) =
            project_agents_and_cached_limits(parsed, &cached_agents, &official_disabled);

        Ok(Self {
            is_windows,
            default_scratch_roots,
            custom_scratch_roots,
            direct_custom_root,
            known_isolated,
            known_direct,
            registered_project_keys,
            registered_project_by_key,
            worktree_exact,
            worktree_prefixes,
            agent_names,
            limits,
            unreported_candidates,
        })
    }

    pub(super) fn is_scratch(&self, folder: &str) -> bool {
        if folder.is_empty() {
            return false;
        }
        let key = path_key(folder, self.is_windows);
        let sep = if self.is_windows { '\\' } else { '/' };

        for def_key in &self.default_scratch_roots {
            if is_key_inside(&key, def_key, sep) {
                return true;
            }
        }
        for known in &self.known_isolated {
            if key == *known || is_key_inside(&key, known, sep) {
                return true;
            }
        }
        for custom_key in &self.custom_scratch_roots {
            let prefix = key_prefix(custom_key, sep);
            if let Some(rest) = key.strip_prefix(&prefix) {
                let first_seg = rest.split(sep).next().unwrap_or("");
                if is_scratch_subdir_name(first_seg) {
                    return true;
                }
            }
        }
        let matches_active_direct =
            self.direct_custom_root && self.custom_scratch_roots.contains(&key);
        if matches_active_direct || self.known_direct.contains(&key) {
            return !self.registered_project_keys.contains(&key);
        }
        false
    }

    pub(super) fn worktree_project(&self, folder: &str) -> Option<&str> {
        if folder.is_empty()
            || (self.worktree_exact.is_empty() && self.worktree_prefixes.is_empty())
        {
            return None;
        }
        let key = path_key(folder, self.is_windows);
        if let Some(project) = self.worktree_exact.get(&key) {
            return Some(project.as_str());
        }
        let sep = if self.is_windows { '\\' } else { '/' };
        for (prefix_key, project) in &self.worktree_prefixes {
            if is_key_inside(&key, prefix_key, sep) {
                return Some(project.as_str());
            }
        }
        None
    }

    pub(super) fn resolve_registered_project(&self, raw: &str) -> Option<&str> {
        if raw.is_empty() {
            return None;
        }
        let key = path_key(raw, self.is_windows);
        self.registered_project_by_key.get(&key).map(String::as_str)
    }

    pub(super) fn agent_names(&self) -> &BTreeMap<String, String> {
        &self.agent_names
    }

    pub(super) fn limits(&self) -> &[WirePlanCard] {
        &self.limits
    }

    pub(super) fn unreported_agents(&self, summary_agents: &[String]) -> Vec<String> {
        summary_agents
            .iter()
            .filter(|id| self.unreported_candidates.contains(id.as_str()))
            .cloned()
            .collect()
    }
}

fn load_cached_agents(profile: &Path) -> Result<HashMap<String, CachedAgentInfo>, &'static str> {
    let Some(bytes) = read_safe_state_bytes(profile, "agents.json", MAX_AGENTS_JSON_BYTES)? else {
        return Ok(HashMap::new());
    };
    let root: Value = serde_json::from_slice(&bytes).map_err(|_| "request_failed")?;
    let Some(obj) = root.as_object() else {
        return Err("request_failed");
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("request_failed");
    }
    let Some(agents_obj) = obj.get("agents").and_then(Value::as_object) else {
        return Err("request_failed");
    };
    let mut out = HashMap::new();
    for (id, entry_val) in agents_obj {
        if !is_real_agent(id) {
            continue;
        }
        let Some(entry) = entry_val.as_object() else {
            continue;
        };
        let (account_kind, account_label, account_tier) =
            match entry.get("account").and_then(Value::as_object) {
                Some(acc) => (
                    acc.get("kind").and_then(Value::as_str).map(str::to_owned),
                    acc.get("label")
                        .and_then(Value::as_str)
                        .and_then(|s| safe_display_label(s, 60)),
                    acc.get("tier")
                        .and_then(Value::as_str)
                        .and_then(|s| safe_display_label(s, 24)),
                ),
                None => (None, None, None),
            };
        let mut limits: Vec<WirePlanLimit> = entry
            .get("limits")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(sanitize_cached_limit).collect())
            .unwrap_or_default();
        limits.sort_by_key(|l| window_sort_rank(&l.window));
        let limits = with_pools(limits);
        let balances = sanitize_cached_balances(entry.get("balances"));
        let mut providers = Vec::new();
        if harness_of(id) == "opencode"
            && let Some(raw_providers) = entry.get("providers").and_then(Value::as_array)
        {
            for prov_val in raw_providers {
                let Some(prov) = prov_val.as_object() else {
                    continue;
                };
                let Some(usage) = prov.get("usage").and_then(Value::as_object) else {
                    continue;
                };
                let mut prov_limits: Vec<WirePlanLimit> = usage
                    .get("limits")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().filter_map(sanitize_cached_limit).collect())
                    .unwrap_or_default();
                if prov_limits.is_empty() {
                    continue;
                }
                prov_limits.sort_by_key(|l| window_sort_rank(&l.window));
                let prov_id = prov
                    .get("id")
                    .and_then(Value::as_str)
                    .and_then(|s| safe_display_label(s, 64))
                    .unwrap_or_else(|| "provider".to_owned());
                let prov_name = prov
                    .get("name")
                    .and_then(Value::as_str)
                    .and_then(|s| safe_display_label(s, 80));
                let prov_balances = sanitize_cached_balances(usage.get("balances"));
                providers.push(CachedProviderLimits {
                    id: prov_id,
                    name: prov_name,
                    limits: prov_limits,
                    balances: prov_balances,
                });
            }
        }
        let reports_limits = entry
            .get("init")
            .and_then(Value::as_object)
            .and_then(|init| init.get("capabilities"))
            .and_then(Value::as_object)
            .and_then(|caps| caps.get("reports"))
            .and_then(Value::as_bool);
        out.insert(
            id.clone(),
            CachedAgentInfo {
                account_kind,
                account_label,
                account_tier,
                limits,
                balances,
                providers,
                reports_limits,
            },
        );
    }
    Ok(out)
}

fn opt_non_neg_i64(val: Option<&Value>) -> Option<i64> {
    let n = val?.as_f64()?;
    if !n.is_finite() || n < 0.0 || n > 9_007_199_254_740_991.0 || n.fract() != 0.0 {
        return None;
    }
    Some(n as i64)
}

fn sanitize_cached_limit(raw: &Value) -> Option<WirePlanLimit> {
    let obj = raw.as_object()?;
    let window = safe_display_label(obj.get("window")?.as_str()?, 80)?;
    let label = safe_display_label(obj.get("label")?.as_str()?, 80)?;
    let state = obj.get("state")?.as_str()?;
    if !matches!(state, "ok" | "warning" | "reached") {
        return None;
    }
    let used_raw = obj.get("usedPercent")?.as_f64()?;
    if !used_raw.is_finite() || used_raw < 0.0 {
        return None;
    }
    let used_percent = used_raw.min(100.0);
    let resets_at = opt_non_neg_i64(obj.get("resetsAt"));
    let observed_at = opt_non_neg_i64(obj.get("observedAt")).unwrap_or(0);
    let amount = obj
        .get("amount")
        .and_then(Value::as_object)
        .and_then(|amt| {
            let unit = safe_display_label(amt.get("unit")?.as_str()?, 40)?;
            let used = amt.get("used")?.as_f64()?;
            let total = amt.get("total")?.as_f64()?;
            if !used.is_finite() || used < 0.0 || !total.is_finite() || total <= 0.0 {
                return None;
            }
            Some(WirePlanAmount { used, total, unit })
        });
    let models = obj
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().and_then(|s| safe_display_label(s, 80)))
                .take(32)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let extra_usage = obj
        .get("extraUsage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let parts = window_parts(&window, &label);
    let scope = parts
        .scope
        .as_deref()
        .and_then(|s| safe_display_label(s, 80));
    Some(WirePlanLimit {
        window,
        label,
        state: state.to_owned(),
        used_percent,
        resets_at,
        observed_at,
        pool: None,
        amount,
        models,
        extra_usage,
        kind: parts.kind.map(str::to_owned),
        count: parts.count,
        scope,
    })
}

fn sanitize_cached_balances(raw: Option<&Value>) -> Vec<WirePlanBalance> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter().take(12) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(label) = obj
            .get("label")
            .and_then(Value::as_str)
            .and_then(|s| safe_display_label(s, 60))
        else {
            continue;
        };
        let Some(currency) = obj
            .get("currency")
            .and_then(Value::as_str)
            .and_then(|s| safe_display_label(s, 24))
        else {
            continue;
        };
        let Some(amount) = obj.get("amount").and_then(Value::as_f64) else {
            continue;
        };
        if !amount.is_finite() {
            continue;
        }
        out.push(WirePlanBalance {
            label,
            amount,
            currency,
        });
    }
    out
}

fn format_tier(info: &CachedAgentInfo) -> Option<String> {
    if info.account_kind.as_deref() != Some("account") {
        return None;
    }
    match (&info.account_label, &info.account_tier) {
        (Some(label), Some(tier)) => {
            if label.to_lowercase().contains(&tier.to_lowercase()) {
                Some(label.clone())
            } else {
                Some(format!("{label} {tier}"))
            }
        }
        (Some(label), None) => Some(label.clone()),
        (None, Some(tier)) => Some(tier.clone()),
        (None, None) => None,
    }
}

fn project_agents_and_cached_limits(
    parsed: &ParsedSettings,
    cached: &HashMap<String, CachedAgentInfo>,
    official_disabled: &HashSet<String>,
) -> (BTreeMap<String, String>, Vec<WirePlanCard>, HashSet<String>) {
    let mut agent_names = BTreeMap::new();
    let mut active_ids: Vec<String> = Vec::new();
    let mut seen = HashSet::new();

    // Collect registered real agents in stable order from `parsed`.
    for (id, meta) in &parsed.registered_agents {
        if !is_real_agent(id) {
            continue;
        }
        if let Some(display) = safe_display_label(&meta.name, 80) {
            agent_names.insert(id.clone(), display);
        }
        if !meta.disabled && !meta.hidden && !meta.uninstalled && seen.insert(id.clone()) {
            active_ids.push(id.clone());
        }
    }
    sort_agent_ids(&mut active_ids, &parsed.agent_order);

    let mut limits = Vec::new();
    let mut reported_agents = HashSet::new();
    let mut unreported_candidates = HashSet::new();

    for id in active_ids {
        let Some(info) = cached.get(&id) else {
            continue;
        };
        let name = agent_names
            .get(&id)
            .cloned()
            .or_else(|| default_harness_name(harness_of(&id)).map(str::to_owned))
            .unwrap_or_else(|| id.clone());
        if harness_of(&id) == "opencode"
            && !info.providers.is_empty()
            && !official_disabled.contains(&id)
        {
            for prov in &info.providers {
                limits.push(WirePlanCard {
                    id: format!("{id}:{}", prov.id),
                    agent_id: id.clone(),
                    harness_id: harness_of(&id).to_owned(),
                    agent_name: Some(name.clone()),
                    name: prov.name.clone().unwrap_or_else(|| name.clone()),
                    tier: None,
                    limits: prov.limits.clone(),
                    balances: prov.balances.clone(),
                });
            }
            reported_agents.insert(id);
            continue;
        }
        let has_cached_card = !official_disabled.contains(&id)
            && (!info.limits.is_empty() || !info.balances.is_empty());
        if has_cached_card {
            limits.push(WirePlanCard {
                id: id.clone(),
                agent_id: id.clone(),
                harness_id: harness_of(&id).to_owned(),
                agent_name: Some(name.clone()),
                name,
                tier: format_tier(info),
                limits: info.limits.clone(),
                balances: info.balances.clone(),
            });
            reported_agents.insert(id);
        } else if !reported_agents.contains(&id) {
            let per_request = matches!(info.account_kind.as_deref(), Some("api_key" | "gateway"));
            if per_request || info.reports_limits == Some(false) {
                unreported_candidates.insert(id);
            }
        }
    }

    (agent_names, limits, unreported_candidates)
}
