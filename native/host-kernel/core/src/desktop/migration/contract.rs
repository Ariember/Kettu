//! Universal Import Contract (schemaVersion: 1), validation, identity proposals,
//! and path/deduplication helpers for external tool migration and Session Import 2.0.
//!
//! Mirrors `src/shared/migration-contract.ts`, `src/shared/session-import.ts`,
//! and `src/agent-host/migration/paths.ts`.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{harness_of, is_harness_id};

pub const MIGRATION_SCHEMA_VERSION: u64 = 1;
pub const MIGRATION_SOURCE_IDS: &[&str] = &["orca", "t3", "paseo"];
pub const MIGRATION_BOT_ORIGINS: &[&str] = &["orca", "t3", "paseo", "kettu-zip", "folder"];
pub const MIGRATION_BOT_ROLE_SOURCES: &[&str] = &["ROLE.md", "SOUL.md", "none"];
pub const MIGRATION_IMPORT_TIERS: &[&str] = &["A", "B", "C"];
pub const SKIPPED_ITEM_CATEGORIES: &[&str] = &[
    "credential",
    "secret-memory",
    "auth-home",
    "symlink-escape",
    "unsupported",
];

pub const MIGRATOR_MIN_VERSION: &str = "0.1.0";
pub const MIGRATOR_GITHUB_URL: &str = "https://github.com/KettuAI/migrate/releases";
pub const MIGRATOR_MIRROR_URL: &str = "https://download.kettu.sh/migrate";
pub const MIGRATOR_MANIFEST_FILENAME: &str = "manifest.json";
pub const MIGRATOR_SIGNATURE_FILENAME: &str = "manifest.json.sig";
pub const MIGRATOR_BUNDLE_FILENAME: &str = "kettu-migrate.mjs";
pub const MIGRATOR_MAX_BUNDLE_BYTES: usize = 2 * 1024 * 1024;
pub const MIGRATOR_MAX_MANIFEST_BYTES: usize = 64 * 1024;

pub const MIGRATION_MAX_PROJECTS: usize = 2_000;
pub const MIGRATION_MAX_SESSIONS: usize = 10_000;
pub const MIGRATION_MAX_BOTS: usize = 200;
pub const MIGRATION_MAX_BOT_ID_CHARS: usize = 256;
pub const MIGRATION_MAX_BOT_NAME_CHARS: usize = 128;
pub const MIGRATION_MAX_BOT_HANDLE_CHARS: usize = 128;
pub const MIGRATION_MAX_BOT_SKILL_REFS: usize = 200;
pub const MIGRATION_MAX_BOT_SKILL_REF_CHARS: usize = 256;
pub const MIGRATION_MAX_WORKSPACE_FILES: usize = 200;
pub const MIGRATION_MAX_BOT_MEMORIES: usize = 500;
pub const MIGRATION_MAX_BOT_ROUTINES: usize = 200;
pub const MIGRATION_MAX_REPO_INIT_SCRIPTS: usize = 500;
pub const MIGRATION_MAX_SKIPPED: usize = 5_000;
pub const MIGRATION_MAX_WARNINGS: usize = 2_000;
pub const MIGRATION_MAX_TRANSCRIPT_TURNS: usize = 500;
pub const MIGRATION_MAX_TEXT_CHARS: usize = 200_000;

pub const DEFAULT_DISCOVER_LIMIT: usize = 100;
pub const MAX_DISCOVER_LIMIT: usize = 500;
pub const DEFAULT_IMPORT_BATCH_CONCURRENCY: usize = 4;
pub const MAX_IMPORT_BATCH_CONCURRENCY: usize = 8;
pub const MAX_IMPORT_BATCH_ITEMS: usize = 200;

pub const BOT_AVATAR_PRESETS: &[&str] = &[
    "whale", "fox", "elephant", "penguin", "rabbit", "bear", "owl", "lion", "turtle", "snail",
    "bat", "lamb",
];
pub const BOT_AVATAR_PALETTES: &[&str] = &[
    "fox", "slate", "sage", "indigo", "amber", "rose", "cyan", "plum",
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratorBundleInfo {
    pub filename: String,
    pub size_bytes: usize,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratorReleaseManifest {
    pub schema_version: u64,
    pub version: String,
    pub min_node_version: String,
    pub generated_at: String,
    pub sources: Vec<String>,
    pub bundle: MigratorBundleInfo,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DetectedSource {
    pub source: String,
    pub label: String,
    pub detected: bool,
    pub inspected_paths: Vec<String>,
    pub found_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_hint: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedProject {
    pub id: String,
    pub source: String,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub worktree_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedTranscriptTurn {
    pub role: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedSession {
    pub dedupe_key: String,
    pub source: String,
    pub harness_id: String,
    pub canonical_config_dir: Option<String>,
    pub native_session_id: Option<String>,
    pub title: String,
    pub cwd: String,
    pub project_root: String,
    pub external_worktree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub tier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<Vec<MigratedTranscriptTurn>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedBotMemory {
    pub filename: String,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedBotRoutine {
    pub name: String,
    pub schedule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub enabled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedBot {
    pub id: String,
    pub source: String,
    pub name: String,
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub role_markdown: String,
    pub memories: Vec<MigratedBotMemory>,
    pub skill_refs: Vec<String>,
    pub routines: Vec<MigratedBotRoutine>,
    pub source_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_file_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_markdown_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zip_checked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zip_traversal_rejected_count: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratedRepoInitScript {
    pub source: String,
    pub project_path: String,
    pub filename: String,
    pub file_path: String,
    pub preview: String,
    pub default_selected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkippedItem {
    pub source: String,
    pub category: String,
    pub label: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigrationWarning {
    pub source: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPlanV1 {
    pub schema_version: u64,
    pub migrator_version: String,
    pub generated_at: String,
    pub sources: Vec<DetectedSource>,
    pub projects: Vec<MigratedProject>,
    pub sessions: Vec<MigratedSession>,
    pub bots: Vec<MigratedBot>,
    pub repo_init_scripts: Vec<MigratedRepoInitScript>,
    pub skipped: Vec<SkippedItem>,
    pub warnings: Vec<MigrationWarning>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigrationCacheStatus {
    pub cached: bool,
    pub version: Option<String>,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub verified: bool,
    pub updated_at: Option<String>,
}

impl Default for MigrationCacheStatus {
    fn default() -> Self {
        Self {
            cached: false,
            version: None,
            size_bytes: 0,
            sha256: None,
            verified: false,
            updated_at: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigratorBadge {
    pub version: String,
    pub size_bytes: usize,
    pub sha256: String,
    pub verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MigrationPreviewSummary {
    pub projects_total: usize,
    pub projects_new: usize,
    pub projects_already_added: usize,
    pub projects_repeated: usize,
    pub project_names: Vec<String>,
    pub external_worktrees_count: usize,
    pub sessions_total: usize,
    pub sessions_new: usize,
    pub sessions_already_imported: usize,
    pub sessions_native_count: usize,
    pub sessions_replica_count: usize,
    pub bots_total: usize,
    pub bot_names: Vec<String>,
    pub bot_memories_count: usize,
    pub bot_skill_refs_count: usize,
    pub bot_paused_routines_count: usize,
    pub repo_init_scripts_count: usize,
    pub repo_init_script_filenames: Vec<String>,
    pub repo_init_script_previews: Vec<String>,
    pub skipped_count: usize,
    pub skipped_items: Vec<SkippedItem>,
}

#[derive(Clone, Debug)]
pub struct BotGrantOverride {
    pub path: String,
    pub name: String,
    pub level: String,
}

#[derive(Clone, Debug)]
pub struct BotImportOverride {
    pub bot_id: String,
    pub name: Option<String>,
    pub handle: Option<String>,
    pub avatar: Option<Value>,
    pub grants: Vec<BotGrantOverride>,
}

#[derive(Clone, Debug)]
pub struct MigrationApplyOptions {
    pub import_projects: bool,
    pub import_sessions: bool,
    pub import_bots: bool,
    pub import_repo_init_scripts: bool,
    pub clear_cache_after: bool,
    pub bot_overrides: Option<Vec<BotImportOverride>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposedBotIdentity {
    pub name: String,
    pub handle: String,
    pub collided: bool,
    pub existing_name: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedResumeQuery {
    pub harness_hint: Option<String>,
    pub session_id: String,
}

pub fn source_label(source: &str) -> &'static str {
    match source {
        "orca" => "Orca",
        "t3" => "T3 Code",
        "paseo" => "Paseo",
        _ => "Offline",
    }
}

pub fn is_migration_source_id(value: &str) -> bool {
    MIGRATION_SOURCE_IDS.contains(&value)
}

pub fn is_migration_bot_origin(value: &str) -> bool {
    MIGRATION_BOT_ORIGINS.contains(&value)
}

pub fn is_migration_bot_role_source(value: &str) -> bool {
    MIGRATION_BOT_ROLE_SOURCES.contains(&value)
}

pub fn is_migration_import_tier(value: &str) -> bool {
    MIGRATION_IMPORT_TIERS.contains(&value)
}

pub fn is_session_import_tier(value: &str) -> bool {
    matches!(value, "native" | "resumable" | "replica")
}

pub fn is_skipped_item_category(value: &str) -> bool {
    SKIPPED_ITEM_CATEGORIES.contains(&value)
}

pub fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn is_migrator_version(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

pub fn compare_semver(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> (u64, u64, u64) {
        let mut it = s.split('.').map(|p| p.parse::<u64>().unwrap_or(0));
        (
            it.next().unwrap_or(0),
            it.next().unwrap_or(0),
            it.next().unwrap_or(0),
        )
    };
    parse(a).cmp(&parse(b))
}

pub fn slice_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

pub fn slugify_bot_handle(raw: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            slug.push(lower);
            prev_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace() || !lower.is_ascii())
            && !slug.is_empty()
            && !prev_dash
        {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let trimmed = slug.trim_matches(['-', '_']);
    if trimmed.is_empty() {
        "bot".to_owned()
    } else {
        trimmed.chars().take(32).collect()
    }
}

pub fn is_bot_only_migration_plan(plan: &MigrationPlanV1) -> bool {
    if plan.migrator_version == "offline-zip" || plan.migrator_version == "offline-folder" {
        return true;
    }
    !plan.bots.is_empty()
        && plan.projects.is_empty()
        && plan.sessions.is_empty()
        && plan.repo_init_scripts.is_empty()
}

pub fn propose_standalone_bot_identity(
    raw_name: &str,
    raw_handle: &str,
    existing_bots: &[(String, String)],
) -> ProposedBotIdentity {
    let base_trimmed = slice_chars(raw_name.trim(), 60);
    let base_name = if base_trimmed.is_empty() {
        "Imported Bot".to_owned()
    } else {
        base_trimmed
    };
    let mut used_names: HashMap<String, String> = HashMap::with_capacity(existing_bots.len());
    let mut used_handles: HashSet<String> = HashSet::with_capacity(existing_bots.len());
    for (name, handle) in existing_bots {
        used_names.insert(name.trim().to_lowercase(), name.clone());
        used_handles.insert(handle.trim().to_lowercase());
    }

    let existing_name = used_names.get(&base_name.to_lowercase()).cloned();
    let mut name = base_name.clone();
    let mut collided = false;
    if existing_name.is_some() {
        collided = true;
        for n in 2..10_000usize {
            let suffix = format!(" {n}");
            let head = slice_chars(&base_name, 60usize.saturating_sub(suffix.len()).max(1));
            let candidate = format!("{head}{suffix}");
            if !used_names.contains_key(&candidate.to_lowercase()) {
                name = candidate;
                break;
            }
        }
    }

    let base_handle = slugify_bot_handle(if raw_handle.trim().is_empty() {
        &base_name
    } else {
        raw_handle
    });
    let mut handle = base_handle.clone();
    let mut h_suffix = 2usize;
    while used_handles.contains(&handle) {
        let suffix = format!("-{h_suffix}");
        let head = slice_chars(&base_handle, 32usize.saturating_sub(suffix.len()).max(1));
        handle = format!("{head}{suffix}");
        h_suffix += 1;
    }

    ProposedBotIdentity {
        name,
        handle,
        collided,
        existing_name,
    }
}

pub fn normalize_self_contained_avatar(raw: &Value) -> Option<Value> {
    let obj = raw.as_object()?;
    let kind = obj.get("kind").and_then(Value::as_str)?;
    let palette = obj
        .get("palette")
        .and_then(Value::as_str)
        .filter(|p| BOT_AVATAR_PALETTES.contains(p))?;
    match kind {
        "preset" => {
            let preset = obj
                .get("preset")
                .and_then(Value::as_str)
                .filter(|p| BOT_AVATAR_PRESETS.contains(p))?;
            Some(json!({
                "kind": "preset",
                "preset": preset,
                "palette": palette,
            }))
        }
        "monogram" => {
            let label = obj
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty() && s.chars().count() <= 4 && !s.chars().any(char::is_control)
                })?;
            Some(json!({
                "kind": "monogram",
                "label": label,
                "palette": palette,
            }))
        }
        _ => None,
    }
}

pub fn normalize_local_path(raw: &str, is_windows: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let decoded = if let Some(rest) = trimmed.strip_prefix("file://") {
        let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
        let unescaped = percent_decode_path(path_part);
        if is_windows
            && unescaped.starts_with('/')
            && unescaped.len() >= 3
            && unescaped.as_bytes()[1].is_ascii_alphabetic()
            && unescaped.as_bytes()[2] == b':'
        {
            unescaped[1..].to_owned()
        } else {
            unescaped
        }
    } else {
        trimmed.to_owned()
    };

    if is_windows {
        let mut s = decoded;
        if let Some(rest) = s
            .strip_prefix("\\\\?\\UNC\\")
            .or_else(|| s.strip_prefix("\\\\?\\unc\\"))
        {
            s = format!("\\\\{rest}");
        } else if let Some(rest) = s.strip_prefix("\\\\?\\") {
            s = rest.to_owned();
        }
        s = s.replace('/', "\\");
        if s.len() == 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1] == b':' {
            return format!("{s}\\");
        }
        if s.len() >= 3
            && s.as_bytes()[0].is_ascii_alphabetic()
            && s.as_bytes()[1] == b':'
            && s[2..].bytes().all(|b| b == b'\\')
        {
            return format!("{}:\\", &s[..1]);
        }
        if s.starts_with("\\\\") {
            let body = collapse_slashes(&s[2..], '\\');
            let body = body.trim_end_matches('\\');
            return format!("\\\\{body}");
        }
        let collapsed = collapse_slashes(&s, '\\');
        let root_len = if collapsed.len() >= 3
            && collapsed.as_bytes()[0].is_ascii_alphabetic()
            && collapsed.as_bytes()[1] == b':'
            && collapsed.as_bytes()[2] == b'\\'
        {
            3
        } else if collapsed.starts_with('\\') {
            1
        } else {
            0
        };
        let mut end = collapsed.len();
        while end > root_len && collapsed.as_bytes()[end - 1] == b'\\' {
            end -= 1;
        }
        collapsed[..end].to_owned()
    } else {
        let collapsed = collapse_slashes(&decoded, '/');
        if collapsed.len() > 1 {
            collapsed.trim_end_matches('/').to_owned()
        } else {
            collapsed
        }
    }
}

pub fn normalize_migration_path(value: &str, is_windows: bool) -> String {
    normalize_local_path(value, is_windows)
}

fn collapse_slashes(value: &str, sep: char) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev = false;
    for ch in value.chars() {
        if ch == sep {
            if !prev {
                out.push(ch);
                prev = true;
            }
        } else {
            out.push(ch);
            prev = false;
        }
    }
    out
}

fn percent_decode_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn canonical_config_dir_key(config_dir: Option<&str>, is_windows: bool) -> String {
    let Some(raw) = config_dir else {
        return String::new();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = normalize_local_path(trimmed, is_windows);
    if is_windows {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

pub fn path_key(path: &str, is_windows: bool) -> String {
    let normalized = normalize_local_path(path, is_windows);
    if is_windows {
        normalized.to_lowercase()
    } else {
        normalized
    }
}

pub fn same_path(a: &str, b: &str, is_windows: bool) -> bool {
    path_key(a, is_windows) == path_key(b, is_windows)
}

pub fn is_absolute_path_str(raw: &str, is_windows: bool) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return false;
    }
    if is_windows {
        let bytes = s.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return true;
        }
        if s.starts_with("\\\\") || s.starts_with("//") {
            return true;
        }
        // Also accept POSIX-style absolute paths when running tests cross-platform.
        s.starts_with('/')
    } else {
        s.starts_with('/')
    }
}

pub fn canonicalize_existing_ancestor(raw: &str, is_windows: bool) -> String {
    let normalized = normalize_local_path(raw, is_windows);
    if normalized.is_empty() || is_windows != cfg!(windows) {
        return normalized;
    }
    let mut current = PathBuf::from(&normalized);
    let mut tail: Vec<String> = Vec::new();
    loop {
        match std::fs::canonicalize(&current) {
            Ok(real) => {
                let mut out = real;
                for seg in tail.into_iter().rev() {
                    out.push(seg);
                }
                let raw_str = out.to_string_lossy().into_owned();
                return normalize_local_path(&raw_str, is_windows);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                let Some(name) = current
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                else {
                    return normalized;
                };
                let Some(parent) = current.parent() else {
                    return normalized;
                };
                if parent == current {
                    return normalized;
                }
                tail.push(name);
                current = parent.to_path_buf();
            }
            Err(_) => return normalized,
        }
    }
}

pub fn session_import_dedupe_key(
    harness_id: &str,
    canonical_config_dir: Option<&str>,
    native_session_id: &str,
    is_windows: bool,
) -> String {
    let dir_key = canonical_config_dir_key(canonical_config_dir, is_windows);
    format!("{harness_id}\0{dir_key}\0{}", native_session_id.trim())
}

pub fn opens_in_any_folder(harness_id: &str) -> bool {
    matches!(harness_id, "antigravity" | "codex")
}

pub fn resolve_harness_id(raw: &str) -> Option<&'static str> {
    let normalized = raw.trim().to_ascii_lowercase();
    let mapped = match normalized.as_str() {
        "claude" | "claude_code" => "claude-code",
        "codex-cli" | "openai-codex" => "codex",
        "gemini-cli" => "gemini",
        "github-copilot" => "copilot",
        "cursor-agent" => "cursor",
        other => other,
    };
    crate::desktop::agents::catalog::HARNESS_ORDER
        .iter()
        .copied()
        .find(|&h| h == mapped)
}

pub fn parse_resume_query(query: &str) -> Option<ParsedResumeQuery> {
    static PATTERNS: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        vec![
            (
                "claude-code",
                Regex::new(r#"(?i)^claude(?:\.exe)?\s+(?:--resume|-r)\s+["']?([^\s"']+)["']?"#)
                    .unwrap(),
            ),
            (
                "codex",
                Regex::new(r#"(?i)^codex(?:\.exe)?\s+(?:resume|--resume)\s+["']?([^\s"']+)["']?"#)
                    .unwrap(),
            ),
            (
                "zcode",
                Regex::new(
                    r#"(?i)^zcode(?:\.exe)?\s+(?:--resume|-r|resume)\s+["']?([^\s"']+)["']?"#,
                )
                .unwrap(),
            ),
            (
                "opencode",
                Regex::new(r#"(?i)^opencode(?:\.exe)?\s+(?:--session|-s)\s+["']?([^\s"']+)["']?"#)
                    .unwrap(),
            ),
            (
                "pi",
                Regex::new(r#"(?i)^pi(?:\.exe)?\s+(?:--session|-s)\s+["']?([^\s"']+)["']?"#)
                    .unwrap(),
            ),
            (
                "gemini",
                Regex::new(r#"(?i)^gemini(?:\.exe)?\s+(?:--resume|-r)\s+["']?([^\s"']+)["']?"#)
                    .unwrap(),
            ),
            (
                "copilot",
                Regex::new(
                    r#"(?i)^(?:copilot(?:\.exe)?|gh\s+copilot)\s+(?:--resume|-r)\s+["']?([^\s"']+)["']?"#,
                )
                .unwrap(),
            ),
            (
                "cline",
                Regex::new(
                    r#"(?i)^cline(?:\.exe)?\s+(?:--resume|-r|task)\s+["']?([^\s"']+)["']?"#,
                )
                .unwrap(),
            ),
            (
                "cursor",
                Regex::new(
                    r#"(?i)^(?:cursor-agent(?:\.exe)?|agent)\s+(?:--resume|-r)\s+["']?([^\s"']+)["']?"#,
                )
                .unwrap(),
            ),
        ]
    });
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    for (harness, re) in patterns {
        if let Some(caps) = re.captures(trimmed)
            && let Some(id) = caps.get(1)
        {
            return Some(ParsedResumeQuery {
                harness_hint: Some((*harness).to_owned()),
                session_id: id.as_str().to_owned(),
            });
        }
    }
    None
}

fn read_str(val: Option<&Value>, max_chars: usize) -> Option<String> {
    let s = val?.as_str()?;
    Some(slice_chars(s, max_chars))
}

fn read_non_empty_str(val: Option<&Value>, max_chars: usize) -> Option<String> {
    let s = read_str(val, max_chars)?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn read_str_array(val: Option<&Value>, max_items: usize, max_chars: usize) -> Option<Vec<String>> {
    let arr = val?.as_array()?;
    if arr.len() > max_items {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(read_str(Some(item), max_chars)?);
    }
    Some(out)
}

pub fn validate_migrator_manifest(raw: &Value) -> Result<MigratorReleaseManifest, String> {
    let obj = raw
        .as_object()
        .ok_or_else(|| "Migrator manifest must be a JSON object".to_owned())?;
    if obj.get("schemaVersion").and_then(Value::as_u64) != Some(MIGRATION_SCHEMA_VERSION) {
        return Err("Unsupported migrator manifest schemaVersion".to_owned());
    }
    let version = read_non_empty_str(obj.get("version"), 64)
        .filter(|v| is_migrator_version(v))
        .ok_or_else(|| "Migrator manifest is missing a valid version".to_owned())?;
    let min_node_version = read_non_empty_str(obj.get("minNodeVersion"), 32)
        .ok_or_else(|| "Migrator manifest is missing a valid minNodeVersion".to_owned())?;
    let generated_at = read_non_empty_str(obj.get("generatedAt"), 64)
        .ok_or_else(|| "Migrator manifest is missing generatedAt".to_owned())?;
    let raw_sources = obj
        .get("sources")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= 20)
        .ok_or_else(|| "Migrator manifest sources must be a non-empty list".to_owned())?;
    let sources: Vec<String> = MIGRATION_SOURCE_IDS
        .iter()
        .filter(|&&id| raw_sources.iter().any(|v| v.as_str() == Some(id)))
        .map(|&s| s.to_owned())
        .collect();
    let bundle = obj
        .get("bundle")
        .and_then(Value::as_object)
        .ok_or_else(|| "Migrator manifest is missing bundle metadata".to_owned())?;
    if bundle.get("filename").and_then(Value::as_str) != Some(MIGRATOR_BUNDLE_FILENAME) {
        return Err("Unexpected migrator bundle filename".to_owned());
    }
    let size_bytes = bundle
        .get("sizeBytes")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        .filter(|&n| n > 0 && n <= MIGRATOR_MAX_BUNDLE_BYTES)
        .ok_or_else(|| "Migrator bundle sizeBytes is out of allowed bounds".to_owned())?;
    let sha256 = bundle
        .get("sha256")
        .and_then(Value::as_str)
        .filter(|s| is_sha256_hex(s))
        .map(|s| s.to_ascii_lowercase())
        .ok_or_else(|| {
            "Migrator manifest bundle.sha256 must be a 64-char hex SHA-256".to_owned()
        })?;
    Ok(MigratorReleaseManifest {
        schema_version: MIGRATION_SCHEMA_VERSION,
        version,
        min_node_version,
        generated_at,
        sources,
        bundle: MigratorBundleInfo {
            filename: MIGRATOR_BUNDLE_FILENAME.to_owned(),
            size_bytes,
            sha256,
        },
    })
}

pub fn validate_migration_plan_v1(raw: &Value) -> Result<MigrationPlanV1, String> {
    let obj = raw
        .as_object()
        .ok_or_else(|| "Migration plan must be a JSON object".to_owned())?;
    if obj.get("schemaVersion").and_then(Value::as_u64) != Some(MIGRATION_SCHEMA_VERSION) {
        return Err("Unsupported migration schemaVersion (expected 1)".to_owned());
    }
    let migrator_version = read_non_empty_str(obj.get("migratorVersion"), 64)
        .ok_or_else(|| "Migration plan is missing migratorVersion".to_owned())?;
    let generated_at = read_non_empty_str(obj.get("generatedAt"), 64)
        .ok_or_else(|| "Migration plan is missing generatedAt".to_owned())?;

    // sources
    let raw_sources = obj
        .get("sources")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= 20)
        .ok_or_else(|| "Migration plan sources must be an array".to_owned())?;
    let mut sources = Vec::with_capacity(raw_sources.len());
    for (i, entry) in raw_sources.iter().enumerate() {
        let e = entry
            .as_object()
            .ok_or_else(|| format!("sources[{i}] has an invalid source id"))?;
        let source = e
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| is_migration_source_id(s))
            .ok_or_else(|| format!("sources[{i}] has an invalid source id"))?;
        let label = read_non_empty_str(e.get("label"), 80)
            .unwrap_or_else(|| source_label(source).to_owned());
        let detected = e
            .get("detected")
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("sources[{i}].detected must be a boolean"))?;
        let inspected_paths = read_str_array(e.get("inspectedPaths"), 50, 4096)
            .ok_or_else(|| format!("sources[{i}] paths must be string arrays"))?;
        let found_paths = read_str_array(e.get("foundPaths"), 50, 4096)
            .ok_or_else(|| format!("sources[{i}] paths must be string arrays"))?;
        let summary_hint = e.get("summaryHint").and_then(|v| read_str(Some(v), 500));
        sources.push(DetectedSource {
            source: source.to_owned(),
            label,
            detected,
            inspected_paths,
            found_paths,
            summary_hint,
        });
    }

    // projects
    let raw_projects = obj
        .get("projects")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MIGRATION_MAX_PROJECTS)
        .ok_or_else(|| "Migration plan projects must be a bounded array".to_owned())?;
    let mut projects = Vec::with_capacity(raw_projects.len());
    for (i, entry) in raw_projects.iter().enumerate() {
        let e = entry
            .as_object()
            .ok_or_else(|| format!("projects[{i}] is invalid"))?;
        let source = e
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| is_migration_source_id(s))
            .ok_or_else(|| format!("projects[{i}] is invalid"))?;
        let id = read_non_empty_str(e.get("id"), 256)
            .ok_or_else(|| format!("projects[{i}] is missing required fields"))?;
        let name = read_non_empty_str(e.get("name"), 256)
            .ok_or_else(|| format!("projects[{i}] is missing required fields"))?;
        let project_path = read_non_empty_str(e.get("path"), 4096)
            .ok_or_else(|| format!("projects[{i}] is missing required fields"))?;
        let worktree_paths = match e.get("worktreePaths") {
            None => Vec::new(),
            Some(v) => read_str_array(Some(v), 500, 4096)
                .ok_or_else(|| format!("projects[{i}] is missing required fields"))?,
        };
        let default_branch = read_non_empty_str(e.get("defaultBranch"), 256);
        projects.push(MigratedProject {
            id,
            source: source.to_owned(),
            name,
            path: project_path,
            worktree_paths,
            default_branch,
        });
    }

    // sessions
    let raw_sessions = obj
        .get("sessions")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MIGRATION_MAX_SESSIONS)
        .ok_or_else(|| "Migration plan sessions must be a bounded array".to_owned())?;
    let mut sessions = Vec::with_capacity(raw_sessions.len());
    for (i, entry) in raw_sessions.iter().enumerate() {
        let e = entry
            .as_object()
            .ok_or_else(|| format!("sessions[{i}] is invalid"))?;
        let source = e
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| is_migration_source_id(s))
            .ok_or_else(|| format!("sessions[{i}] is invalid"))?;
        let dedupe_key = read_non_empty_str(e.get("dedupeKey"), 1024)
            .ok_or_else(|| format!("sessions[{i}] is missing required fields"))?;
        let harness_id = read_non_empty_str(e.get("harnessId"), 64)
            .ok_or_else(|| format!("sessions[{i}] is missing required fields"))?;
        let title = match e.get("title") {
            None => String::new(),
            Some(v) => read_str(Some(v), 512)
                .ok_or_else(|| format!("sessions[{i}] is missing required fields"))?,
        };
        let cwd = read_non_empty_str(e.get("cwd"), 4096)
            .ok_or_else(|| format!("sessions[{i}] is missing required fields"))?;
        let project_root = read_non_empty_str(e.get("projectRoot"), 4096)
            .ok_or_else(|| format!("sessions[{i}] is missing required fields"))?;
        let tier = e
            .get("tier")
            .and_then(Value::as_str)
            .filter(|t| is_migration_import_tier(t))
            .ok_or_else(|| format!("sessions[{i}].tier must be A, B, or C"))?;
        let external_worktree = e
            .get("externalWorktree")
            .and_then(Value::as_bool)
            .ok_or_else(|| format!("sessions[{i}].externalWorktree must be a boolean"))?;
        let canonical_config_dir = match e.get("canonicalConfigDir") {
            None | Some(Value::Null) => None,
            Some(v) => Some(read_str(Some(v), 4096).ok_or_else(|| {
                format!("sessions[{i}].canonicalConfigDir must be string or null")
            })?),
        };
        let native_session_id =
            match e.get("nativeSessionId") {
                None | Some(Value::Null) => None,
                Some(v) => Some(read_str(Some(v), 512).ok_or_else(|| {
                    format!("sessions[{i}].nativeSessionId must be string or null")
                })?),
            };
        let transcript = match e.get("transcript") {
            None => None,
            Some(v) => {
                let arr = v
                    .as_array()
                    .ok_or_else(|| format!("sessions[{i}].transcript must be an array"))?;
                let mut turns = Vec::new();
                let mut total_chars = 0usize;
                for raw_turn in arr.iter().take(MIGRATION_MAX_TRANSCRIPT_TURNS) {
                    let Some(tobj) = raw_turn.as_object() else {
                        continue;
                    };
                    let Some(role) = tobj
                        .get("role")
                        .and_then(Value::as_str)
                        .filter(|r| matches!(*r, "user" | "assistant"))
                    else {
                        continue;
                    };
                    let Some(text) = read_str(tobj.get("text"), 40_000) else {
                        continue;
                    };
                    if total_chars + text.chars().count() > MIGRATION_MAX_TEXT_CHARS {
                        break;
                    }
                    total_chars += text.chars().count();
                    let timestamp = read_non_empty_str(tobj.get("timestamp"), 64);
                    turns.push(MigratedTranscriptTurn {
                        role: role.to_owned(),
                        text,
                        timestamp,
                    });
                }
                Some(turns)
            }
        };
        let turn_count = e
            .get("turnCount")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok());
        sessions.push(MigratedSession {
            dedupe_key,
            source: source.to_owned(),
            harness_id,
            canonical_config_dir,
            native_session_id,
            title,
            cwd,
            project_root,
            external_worktree,
            branch: read_non_empty_str(e.get("branch"), 256),
            tier: tier.to_owned(),
            model: read_non_empty_str(e.get("model"), 256),
            created_at: read_non_empty_str(e.get("createdAt"), 64),
            updated_at: read_non_empty_str(e.get("updatedAt"), 64),
            turn_count,
            transcript,
        });
    }

    // bots
    let raw_bots = obj
        .get("bots")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MIGRATION_MAX_BOTS)
        .ok_or_else(|| "Migration plan bots must be a bounded array".to_owned())?;
    let mut bots = Vec::with_capacity(raw_bots.len());
    for (i, entry) in raw_bots.iter().enumerate() {
        let e = entry
            .as_object()
            .ok_or_else(|| format!("bots[{i}] is invalid"))?;
        let source = e
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| is_migration_source_id(s))
            .ok_or_else(|| format!("bots[{i}] is invalid"))?;
        let id = read_non_empty_str(e.get("id"), MIGRATION_MAX_BOT_ID_CHARS)
            .ok_or_else(|| format!("bots[{i}] is missing required fields"))?;
        let name = read_non_empty_str(e.get("name"), MIGRATION_MAX_BOT_NAME_CHARS)
            .ok_or_else(|| format!("bots[{i}] is missing required fields"))?;
        let handle = read_non_empty_str(e.get("handle"), MIGRATION_MAX_BOT_HANDLE_CHARS)
            .ok_or_else(|| format!("bots[{i}] is missing required fields"))?;
        let role_markdown = match e.get("roleMarkdown") {
            None => String::new(),
            Some(v) => read_str(Some(v), MIGRATION_MAX_TEXT_CHARS)
                .ok_or_else(|| format!("bots[{i}] is missing required fields"))?,
        };
        let source_path = read_non_empty_str(e.get("sourcePath"), 4096)
            .ok_or_else(|| format!("bots[{i}] is missing required fields"))?;
        let skill_refs = match e.get("skillRefs") {
            None => Vec::new(),
            Some(v) => read_str_array(
                Some(v),
                MIGRATION_MAX_BOT_SKILL_REFS,
                MIGRATION_MAX_BOT_SKILL_REF_CHARS,
            )
            .ok_or_else(|| format!("bots[{i}] is missing required fields"))?,
        };
        let raw_memories = match e.get("memories") {
            None => &[][..],
            Some(v) => v
                .as_array()
                .filter(|a| a.len() <= MIGRATION_MAX_BOT_MEMORIES)
                .map(Vec::as_slice)
                .ok_or_else(|| format!("bots[{i}].memories must be a bounded array"))?,
        };
        let mut memories = Vec::with_capacity(raw_memories.len());
        for raw_mem in raw_memories {
            let m = raw_mem
                .as_object()
                .ok_or_else(|| format!("bots[{i}].memories contains non-object"))?;
            let filename = read_non_empty_str(m.get("filename"), 256)
                .ok_or_else(|| format!("bots[{i}].memories item is invalid"))?;
            let content = read_str(m.get("content"), MIGRATION_MAX_TEXT_CHARS)
                .ok_or_else(|| format!("bots[{i}].memories item is invalid"))?;
            memories.push(MigratedBotMemory { filename, content });
        }

        let raw_routines = match e.get("routines") {
            None => &[][..],
            Some(v) => v
                .as_array()
                .filter(|a| a.len() <= MIGRATION_MAX_BOT_ROUTINES)
                .map(Vec::as_slice)
                .ok_or_else(|| format!("bots[{i}].routines must be a bounded array"))?,
        };
        let mut routines = Vec::with_capacity(raw_routines.len());
        for raw_routine in raw_routines {
            let r = raw_routine
                .as_object()
                .ok_or_else(|| format!("bots[{i}].routines contains non-object"))?;
            let r_name = read_non_empty_str(r.get("name"), 200)
                .ok_or_else(|| format!("bots[{i}].routines item is missing name or schedule"))?;
            let schedule = read_non_empty_str(r.get("schedule"), 128)
                .ok_or_else(|| format!("bots[{i}].routines item is missing name or schedule"))?;
            let prompt = read_str(r.get("prompt"), 50_000);
            // Safety invariant: migrated routines are ALWAYS paused (`enabled: false`).
            routines.push(MigratedBotRoutine {
                name: r_name,
                schedule,
                prompt,
                enabled: false,
            });
        }

        let description = read_str(e.get("description"), 500);
        let origin = e
            .get("origin")
            .and_then(Value::as_str)
            .filter(|o| is_migration_bot_origin(o))
            .map(str::to_owned);
        let role_source = e
            .get("roleSource")
            .and_then(Value::as_str)
            .filter(|rs| is_migration_bot_role_source(rs))
            .map(str::to_owned);
        let avatar = e.get("avatar").and_then(normalize_self_contained_avatar);
        let workspace_file_count = e
            .get("workspaceFileCount")
            .and_then(Value::as_u64)
            .filter(|&n| n <= 10_000)
            .map(|n| n as usize);
        let workspace_markdown_count = e
            .get("workspaceMarkdownCount")
            .and_then(Value::as_u64)
            .filter(|&n| n <= 10_000)
            .map(|n| n as usize);
        let archive_size_bytes = e
            .get("archiveSizeBytes")
            .and_then(Value::as_u64)
            .filter(|&n| n <= 100 * 1024 * 1024);
        let zip_checked = e.get("zipChecked").and_then(Value::as_bool);
        let zip_traversal_rejected_count = e
            .get("zipTraversalRejectedCount")
            .and_then(Value::as_u64)
            .filter(|&n| n as usize <= MIGRATION_MAX_SKIPPED)
            .map(|n| n as usize);

        bots.push(MigratedBot {
            id,
            source: source.to_owned(),
            name,
            handle,
            description,
            role_markdown,
            memories,
            skill_refs,
            routines,
            source_path,
            origin,
            role_source,
            avatar,
            workspace_file_count,
            workspace_markdown_count,
            archive_size_bytes,
            zip_checked,
            zip_traversal_rejected_count,
        });
    }

    // repoInitScripts
    let raw_scripts = obj
        .get("repoInitScripts")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MIGRATION_MAX_REPO_INIT_SCRIPTS)
        .ok_or_else(|| "Migration plan repoInitScripts must be a bounded array".to_owned())?;
    let mut repo_init_scripts = Vec::with_capacity(raw_scripts.len());
    for (i, entry) in raw_scripts.iter().enumerate() {
        let e = entry
            .as_object()
            .ok_or_else(|| format!("repoInitScripts[{i}] is invalid"))?;
        let source = e
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| is_migration_source_id(s))
            .ok_or_else(|| format!("repoInitScripts[{i}] is invalid"))?;
        let project_path = read_non_empty_str(e.get("projectPath"), 4096)
            .ok_or_else(|| format!("repoInitScripts[{i}] is missing required fields"))?;
        let filename = read_non_empty_str(e.get("filename"), 256)
            .ok_or_else(|| format!("repoInitScripts[{i}] is missing required fields"))?;
        let file_path = read_non_empty_str(e.get("filePath"), 4096)
            .ok_or_else(|| format!("repoInitScripts[{i}] is missing required fields"))?;
        let preview = match e.get("preview") {
            None => String::new(),
            Some(v) => read_str(Some(v), 4096)
                .ok_or_else(|| format!("repoInitScripts[{i}] is missing required fields"))?,
        };
        // Safety invariant: repo init scripts are ALWAYS opt-in (`defaultSelected: false`).
        repo_init_scripts.push(MigratedRepoInitScript {
            source: source.to_owned(),
            project_path,
            filename,
            file_path,
            preview,
            default_selected: false,
        });
    }

    // skipped
    let raw_skipped = obj
        .get("skipped")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MIGRATION_MAX_SKIPPED)
        .ok_or_else(|| "Migration plan skipped must be a bounded array".to_owned())?;
    let mut skipped = Vec::with_capacity(raw_skipped.len());
    for (i, entry) in raw_skipped.iter().enumerate() {
        let e = entry
            .as_object()
            .ok_or_else(|| format!("skipped[{i}] is invalid"))?;
        let source = e
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| is_migration_source_id(s))
            .ok_or_else(|| format!("skipped[{i}] is invalid"))?;
        let category = e
            .get("category")
            .and_then(Value::as_str)
            .filter(|c| is_skipped_item_category(c))
            .ok_or_else(|| format!("skipped[{i}] is invalid"))?;
        let label = read_non_empty_str(e.get("label"), 512)
            .ok_or_else(|| format!("skipped[{i}] is missing label or reason"))?;
        let reason = read_non_empty_str(e.get("reason"), 1024)
            .ok_or_else(|| format!("skipped[{i}] is missing label or reason"))?;
        let item_path = read_str(e.get("path"), 4096);
        skipped.push(SkippedItem {
            source: source.to_owned(),
            category: category.to_owned(),
            label,
            reason,
            path: item_path,
        });
    }

    // warnings
    let raw_warnings = obj
        .get("warnings")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= MIGRATION_MAX_WARNINGS)
        .ok_or_else(|| "Migration plan warnings must be a bounded array".to_owned())?;
    let mut warnings = Vec::with_capacity(raw_warnings.len());
    for (i, entry) in raw_warnings.iter().enumerate() {
        let e = entry
            .as_object()
            .ok_or_else(|| format!("warnings[{i}] is invalid"))?;
        let source = e
            .get("source")
            .and_then(Value::as_str)
            .filter(|s| is_migration_source_id(s))
            .ok_or_else(|| format!("warnings[{i}] is invalid"))?;
        let code = read_non_empty_str(e.get("code"), 128)
            .ok_or_else(|| format!("warnings[{i}] is missing code or message"))?;
        let message = read_non_empty_str(e.get("message"), 2048)
            .ok_or_else(|| format!("warnings[{i}] is missing code or message"))?;
        let label = read_non_empty_str(e.get("label"), 512);
        let warn_path = read_str(e.get("path"), 4096);
        warnings.push(MigrationWarning {
            source: source.to_owned(),
            code,
            label,
            message,
            path: warn_path,
        });
    }

    Ok(MigrationPlanV1 {
        schema_version: MIGRATION_SCHEMA_VERSION,
        migrator_version,
        generated_at,
        sources,
        projects,
        sessions,
        bots,
        repo_init_scripts,
        skipped,
        warnings,
    })
}

pub fn check_only_fields(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if key != "action" && !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

pub fn random_uuid_v4() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    ))
}

pub fn random_hex(num_bytes: usize) -> Result<String, &'static str> {
    let mut buf = vec![0u8; num_bytes];
    getrandom::fill(&mut buf).map_err(|_| "request_failed")?;
    let mut out = String::with_capacity(num_bytes * 2);
    for b in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    Ok(out)
}

pub fn path_basename(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return raw.to_owned();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => {
            let tail = &trimmed[idx + 1..];
            if tail.is_empty() {
                trimmed.to_owned()
            } else {
                tail.to_owned()
            }
        }
        None => trimmed.to_owned(),
    }
}

pub fn path_has_parent_traversal(raw: &str) -> bool {
    Path::new(raw)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
}

pub fn is_valid_harness_or_agent_harness(harness_id: &str) -> bool {
    is_harness_id(harness_id) && harness_of(harness_id) == harness_id
}
