//! Direct local desktop handlers for usage:
//! - `today`: read persisted totals including completed imports. Only explicit sync scans logs.
//! - `service`: local usage snapshots, local external log sync, cached plan limits and quota preferences.
//! - `sync`, `clear_record`, `reimport`, `settings_action`: usage actions routed from desktop settings.
//!
//! Invalid settings, unsupported schema versions, corrupt databases, or unsafe
//! symlink/reparse paths fail closed with explicit domain error codes BEFORE
//! any mutation.

mod db;
mod locations;
mod prefs;
mod pricing;
mod profile_meta;
mod query;
mod record;
mod scan;
mod time_ranges;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use rusqlite::types::ValueRef;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};
use time::OffsetDateTime;

use locations::ScanEnv;
use pricing::{PriceEntry, price_for};
use profile_meta::default_harness_name;
pub use query::{Refresh, refresh};
pub(super) use record::TurnModelUsageState;
pub use record::UsageRecord;
use time_ranges::{local_day_bounds_with, local_offset, now_ms};

const SCHEMA_VERSION: i64 = 11;
const QUARTER_MS: i64 = 900_000;

// Mirrors `LOG_READERS` in `src/agent-host/usage/readers/index.ts`.
// The boolean indicates whether the reader supports `forAgent` per-instance readers.
const LOG_READERS: &[(&str, bool)] = &[
    ("claude-code", true),
    ("codex", true),
    ("opencode", true),
    ("pi", true),
    ("omp", true),
    ("antigravity", false),
    ("gemini", true),
    ("copilot", true),
    ("codebuddy", true),
    ("deepseek", true),
    ("kimi", true),
    ("minimax", true),
    ("grok", true),
    ("qoder", true),
    ("qoder-cn", true),
    ("zcode", true),
    ("cline", true),
    ("qwen", true),
    ("kilo", true),
    ("goose", true),
    ("hermes", true),
    ("mistral-vibe", true),
    ("devin", true),
];

const REQUIRED_BUCKET_COLUMNS: &[&str] = &[
    "quarter",
    "source",
    "agent_id",
    "model",
    "project",
    "reported",
    "rows",
    "input",
    "output",
    "reasoning",
    "cache_read",
    "cache_write",
    "cache_write_1h",
    "turns",
    "cost",
    "model_turns",
    "unknown_requests",
];

#[derive(Debug, Clone)]
struct AddedAgentEntry {
    id: String,
    name: String,
    config_dir: String,
    shared_config: bool,
}

#[derive(Debug, Clone)]
struct ReaderSlot {
    agent_id: String,
    shared_with: Option<String>,
}

#[derive(Debug, Clone)]
struct RegisteredAgentMeta {
    name: String,
    disabled: bool,
    hidden: bool,
    uninstalled: bool,
}

#[derive(Debug, Clone)]
struct ParsedSettings {
    from_computer: bool,
    readers: Vec<ReaderSlot>,
    added_agents: Vec<AddedAgentEntry>,
    disabled_log_agents: HashSet<String>,
    custom_log_paths: HashMap<String, Vec<String>>,
    agent_order: Vec<String>,
    scratch_root: Option<String>,
    scratch_session_subdirs: bool,
    registered_agents: HashMap<String, RegisteredAgentMeta>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogStatusOut {
    agent_id: String,
    rows: u64,
    failed: bool,
    found: Option<bool>,
    first: Option<i64>,
    synced_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    shared_with: Option<String>,
}

#[derive(Debug, Serialize)]
struct TodayOut {
    total: u64,
    cost: Option<f64>,
    unpriced: u64,
    scanning: bool,
    recorded: bool,
    logs: Vec<LogStatusOut>,
}

#[derive(Debug, Default, Clone)]
struct LogStat {
    rows: u64,
    first: i64,
}

#[derive(Debug, Default)]
struct UsageStatsSummary {
    recorded: bool,
    record_since: Option<i64>,
    kettu: HashMap<String, LogStat>,
    logs: HashMap<String, LogStat>,
}

#[derive(Debug, Default)]
struct DayTotals {
    total: u64,
    cost: Option<f64>,
    unpriced: u64,
}

/// Handles desktop `usage` service requests (`load`, `sync`, `status`, `limits`,
/// `externalQuotas`, `refreshExternalQuotas`, `saveQuotaPrefs`).
///
/// Accepts raw profile `settings.json` JSON (`raw`) and the untrusted request payload
/// (`data`), returning explicit safe error codes (`invalid_request`, `unexpected_field`,
/// `unsupported_op`, `unsupported_version`, `not_found`, `project_unavailable`,
/// `operation_restricted`, `request_failed`) on invalid or restricted requests.
pub fn service(profile: &Path, raw: &Value, data: &Value) -> Result<Value, &'static str> {
    query::service(profile, raw, data)
}

/// Handles desktop `settings` action `sync` (`{ "action": "sync" }`).
/// Runs local external agent log scan & import when `usage.fromComputer` is enabled.
pub fn sync(profile: &Path, settings: &Value) -> Result<Value, &'static str> {
    let env = ScanEnv::from_process();
    sync_with(profile, settings, &env, now_ms()?)
}

fn sync_with(
    profile: &Path,
    settings: &Value,
    env: &ScanEnv,
    now: i64,
) -> Result<Value, &'static str> {
    let parsed = parse_settings(settings)?;
    scan::sync_local_logs_with(profile, &parsed, env, now)?;
    Ok(json!({ "synced": true }))
}

/// Handles desktop `settings` action `clearRecord` (`{ "action": "clearRecord", "confirm": true }`).
pub fn clear_record(profile: &Path, data: &Value) -> Result<Value, &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    if obj.len() != 2
        || obj.get("action").and_then(Value::as_str) != Some("clearRecord")
        || obj.get("confirm").and_then(Value::as_bool) != Some(true)
    {
        return Err("invalid_request");
    }
    scan::clear_local_record(profile)?;
    Ok(json!({ "cleared": true }))
}

/// Handles desktop `settings` action `reimport`
/// (`{ "action": "reimport", "agentId": "<id>", "confirm": true }`).
pub fn reimport(profile: &Path, settings: &Value, data: &Value) -> Result<Value, &'static str> {
    let env = ScanEnv::from_process();
    reimport_with(profile, settings, data, &env, now_ms()?)
}

fn reimport_with(
    profile: &Path,
    settings: &Value,
    data: &Value,
    env: &ScanEnv,
    now: i64,
) -> Result<Value, &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    if obj.len() != 3
        || obj.get("action").and_then(Value::as_str) != Some("reimport")
        || obj.get("confirm").and_then(Value::as_bool) != Some(true)
    {
        return Err("invalid_request");
    }
    let Some(agent_id) = obj.get("agentId").and_then(Value::as_str) else {
        return Err("invalid_request");
    };
    if !is_valid_agent_id(agent_id) {
        return Err("invalid_request");
    }
    let parsed = parse_settings(settings)?;
    scan::reimport_local_agent_with(profile, &parsed, agent_id, env, now)?;
    Ok(json!({ "reimported": true }))
}

/// Convenience dispatcher for usage-owned actions routed through the desktop `settings` service:
/// `today`, `sync`, `clearRecord`, and `reimport`. Unrecognized actions return `Err("unsupported_op")`.
pub fn settings_action(
    profile: &Path,
    settings: &Value,
    data: &Value,
) -> Result<Value, &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    match obj.get("action").and_then(Value::as_str) {
        Some("today") => {
            if obj.len() != 1 {
                return Err("unexpected_field");
            }
            today(profile, settings)
        }
        Some("sync") => {
            if obj.len() != 1 {
                return Err("unexpected_field");
            }
            sync(profile, settings)
        }
        Some("clearRecord") => clear_record(profile, data),
        Some("reimport") => reimport(profile, settings, data),
        _ => Err("unsupported_op"),
    }
}

/// Returns the service DATA value for desktop `settings` action `today`.
///
/// Accepts raw profile `settings.json` JSON or `{}`. Returns explicit domain
/// errors when settings or database state are invalid, unsupported, symlinked,
/// or unreadable.
pub fn today(profile: &Path, settings: &Value) -> Result<Value, &'static str> {
    let parsed = parse_settings(settings)?;
    let Some(db_path) = locate_usage_db(profile)? else {
        return serialize_today(&parsed, DayTotals::default(), UsageStatsSummary::default());
    };
    let (from_ms, to_ms) = local_day_bounds_now()?;
    read_today_from_db(&db_path, &parsed, from_ms, to_ms)
}

#[cfg(test)]
fn today_for_bounds(
    profile: &Path,
    settings: &Value,
    from_ms: i64,
    to_ms: i64,
) -> Result<Value, &'static str> {
    let parsed = parse_settings(settings)?;
    let Some(db_path) = locate_usage_db(profile)? else {
        return serialize_today(&parsed, DayTotals::default(), UsageStatsSummary::default());
    };
    read_today_from_db(&db_path, &parsed, from_ms, to_ms)
}

fn read_today_from_db(
    db_path: &Path,
    parsed: &ParsedSettings,
    from_ms: i64,
    to_ms: i64,
) -> Result<Value, &'static str> {
    if to_ms <= from_ms {
        return Err("request_failed");
    }
    let from_quarter = from_ms.div_euclid(QUARTER_MS);
    let to_quarter = to_ms.div_euclid(QUARTER_MS);
    if to_quarter <= from_quarter {
        return Err("request_failed");
    }
    let conn = open_readonly_db(db_path)?;
    let stats = query_stats(&conn)?;
    let totals = query_today_totals(&conn, from_quarter, to_quarter)?;
    serialize_today(parsed, totals, stats)
}

fn serialize_today(
    parsed: &ParsedSettings,
    totals: DayTotals,
    stats: UsageStatsSummary,
) -> Result<Value, &'static str> {
    if let Some(cost) = totals.cost
        && (!cost.is_finite() || cost < 0.0)
    {
        return Err("request_failed");
    }
    let logs = parsed
        .readers
        .iter()
        .map(|slot| {
            let (rows, first) = if slot.shared_with.is_some() {
                (0, None)
            } else if let Some(stat) = stats.logs.get(&slot.agent_id) {
                (stat.rows, Some(stat.first))
            } else {
                (0, None)
            };
            LogStatusOut {
                agent_id: slot.agent_id.clone(),
                rows,
                failed: false,
                found: None,
                first,
                synced_at: None,
                shared_with: slot.shared_with.clone(),
            }
        })
        .collect();
    let out = TodayOut {
        total: totals.total,
        cost: totals.cost,
        unpriced: totals.unpriced,
        scanning: false,
        recorded: stats.recorded,
        logs,
    };
    serde_json::to_value(out).map_err(|_| "request_failed")
}

fn parse_settings(settings: &Value) -> Result<ParsedSettings, &'static str> {
    let Some(root) = settings.as_object() else {
        return Err("request_failed");
    };
    if let Some(version) = root.get("version")
        && version.as_u64() != Some(1)
    {
        return Err("request_failed");
    }

    // Desktop defaults `usage.fromComputer` to false (`live-settings.ts`).
    let mut from_computer = false;
    let mut disabled_log_agents = HashSet::new();
    let mut custom_log_paths: HashMap<String, Vec<String>> = HashMap::new();
    if let Some(usage_val) = root.get("usage") {
        let Some(usage_obj) = usage_val.as_object() else {
            return Err("request_failed");
        };
        if let Some(fc_val) = usage_obj.get("fromComputer") {
            let Some(fc) = fc_val.as_bool() else {
                return Err("request_failed");
            };
            from_computer = fc;
        }
        if let Some(disabled_val) = usage_obj.get("disabledLogAgents")
            && !disabled_val.is_null()
        {
            let Some(items) = disabled_val.as_array() else {
                return Err("request_failed");
            };
            for item in items {
                if let Some(id) = item.as_str()
                    && is_valid_agent_id(id)
                {
                    disabled_log_agents.insert(id.to_owned());
                }
            }
        }
        if let Some(custom_val) = usage_obj.get("customLogPaths")
            && !custom_val.is_null()
        {
            let Some(map) = custom_val.as_object() else {
                return Err("request_failed");
            };
            for (agent_id, list_val) in map {
                if !is_valid_agent_id(agent_id) {
                    continue;
                }
                let Some(items) = list_val.as_array() else {
                    continue;
                };
                let mut cleaned = Vec::new();
                let mut seen = HashSet::new();
                for item in items {
                    if let Some(s) = item.as_str() {
                        let trimmed = s.trim();
                        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                            cleaned.push(trimmed.to_owned());
                        }
                    }
                }
                if !cleaned.is_empty() {
                    custom_log_paths.insert(agent_id.clone(), cleaned);
                }
            }
        }
    }

    let mut added_agents = Vec::new();
    if let Some(added_val) = root.get("addedAgents") {
        let Some(items) = added_val.as_array() else {
            return Err("request_failed");
        };
        for item in items {
            let Some(obj) = item.as_object() else {
                return Err("request_failed");
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                return Err("request_failed");
            };
            if !is_valid_agent_id(id) {
                return Err("request_failed");
            }
            let Some(name) = obj.get("name").and_then(Value::as_str) else {
                return Err("request_failed");
            };
            let Some(config_dir) = obj.get("configDir").and_then(Value::as_str) else {
                return Err("request_failed");
            };
            if !obj.get("created").is_some_and(Value::is_boolean) {
                return Err("request_failed");
            }
            let shared_config = match obj.get("sharedConfig") {
                None => false,
                Some(Value::Bool(flag)) => *flag,
                Some(_) => return Err("request_failed"),
            };
            added_agents.push(AddedAgentEntry {
                id: id.to_owned(),
                name: name.to_owned(),
                config_dir: config_dir.to_owned(),
                shared_config,
            });
        }
    }

    let mut disabled_agents = HashSet::new();
    if let Some(raw_disabled) = root.get("disabledAgents")
        && !raw_disabled.is_null()
    {
        let Some(items) = raw_disabled.as_array() else {
            return Err("request_failed");
        };
        for item in items {
            if let Some(id) = item.as_str()
                && is_valid_agent_id(id)
            {
                disabled_agents.insert(id.to_owned());
            }
        }
    }

    let mut agent_order = Vec::new();
    if let Some(raw_order) = root.get("agentOrder")
        && !raw_order.is_null()
    {
        let Some(items) = raw_order.as_array() else {
            return Err("request_failed");
        };
        for item in items {
            if let Some(id) = item.as_str()
                && is_valid_agent_id(id)
                && !agent_order.iter().any(|existing| existing == id)
            {
                agent_order.push(id.to_owned());
            }
        }
    }

    let mut scratch_root = None;
    let mut scratch_session_subdirs = true;
    if let Some(general) = root.get("general").and_then(Value::as_object) {
        if let Some(sr) = general.get("scratchRoot").and_then(Value::as_str) {
            let trimmed = sr.trim();
            if !trimmed.is_empty() {
                scratch_root = Some(trimmed.to_owned());
            }
        }
        if let Some(flag) = general
            .get("scratchSessionSubdirs")
            .and_then(Value::as_bool)
        {
            scratch_session_subdirs = flag;
        }
    }

    let registered_agents = collect_registered_agents(root, &added_agents, &disabled_agents);
    let readers = build_active_readers(&added_agents);

    Ok(ParsedSettings {
        from_computer,
        readers,
        added_agents,
        disabled_log_agents,
        custom_log_paths,
        agent_order,
        scratch_root,
        scratch_session_subdirs,
        registered_agents,
    })
}

fn collect_registered_agents(
    root: &serde_json::Map<String, Value>,
    added_agents: &[AddedAgentEntry],
    disabled_agents: &HashSet<String>,
) -> HashMap<String, RegisteredAgentMeta> {
    let mut map: HashMap<String, RegisteredAgentMeta> = HashMap::new();

    // Base harness entries: mirror `broker.rs::registered_agents()` when `agents` is absent
    // (`codex` + `antigravity` + `detected`, overlaid by `agentOverrides`), or read `agents` directly.
    let mut raw_entries: HashMap<String, (bool, Option<String>, bool, bool)> = HashMap::new();
    if let Some(agents_obj) = root.get("agents").and_then(Value::as_object) {
        for (id, entry_val) in agents_obj {
            if !is_real_agent(id) {
                continue;
            }
            let Some(entry) = entry_val.as_object() else {
                continue;
            };
            let enabled = entry.get("enabled").and_then(Value::as_bool) == Some(true);
            let name = entry.get("name").and_then(Value::as_str).map(str::to_owned);
            let hidden = entry
                .get("hidden")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let uninstalled = entry
                .get("uninstalled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            raw_entries.insert(id.clone(), (enabled, name, hidden, uninstalled));
        }
    } else {
        for id in ["codex", "antigravity"] {
            raw_entries.insert(id.to_owned(), (true, None, false, false));
        }
        if let Some(detected) = root.get("detected").and_then(Value::as_array) {
            for id in detected.iter().filter_map(Value::as_str) {
                if is_real_agent(id) {
                    raw_entries
                        .entry(id.to_owned())
                        .or_insert((true, None, false, false));
                }
            }
        }
        if let Some(overrides) = root.get("agentOverrides").and_then(Value::as_object) {
            for (id, entry_val) in overrides {
                if !is_real_agent(id) {
                    continue;
                }
                let Some(entry) = entry_val.as_object() else {
                    continue;
                };
                let slot = raw_entries
                    .entry(id.clone())
                    .or_insert((false, None, false, false));
                if let Some(en) = entry.get("enabled").and_then(Value::as_bool) {
                    slot.0 = en;
                }
                if let Some(n) = entry.get("name").and_then(Value::as_str) {
                    slot.1 = Some(n.to_owned());
                }
                if let Some(h) = entry.get("hidden").and_then(Value::as_bool) {
                    slot.2 = h;
                }
                if let Some(u) = entry.get("uninstalled").and_then(Value::as_bool) {
                    slot.3 = u;
                }
            }
        }
    }

    for (id, (enabled, custom_name, hidden, uninstalled)) in &raw_entries {
        if !enabled {
            continue;
        }
        let name = custom_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| default_harness_name(harness_of(id)).map(str::to_owned))
            .unwrap_or_else(|| id.clone());
        map.insert(
            id.clone(),
            RegisteredAgentMeta {
                name,
                disabled: disabled_agents.contains(id),
                hidden: *hidden,
                uninstalled: *uninstalled,
            },
        );
    }

    for added in added_agents {
        if !is_real_agent(&added.id) {
            continue;
        }
        let parent_uninstalled = raw_entries
            .get(harness_of(&added.id))
            .is_some_and(|(_, _, _, u)| *u);
        if parent_uninstalled {
            continue;
        }
        let name = if added.name.trim().is_empty() {
            default_harness_name(harness_of(&added.id))
                .unwrap_or(added.id.as_str())
                .to_owned()
        } else {
            added.name.clone()
        };
        map.insert(
            added.id.clone(),
            RegisteredAgentMeta {
                name,
                disabled: disabled_agents.contains(&added.id),
                hidden: false,
                uninstalled: false,
            },
        );
    }

    map
}

fn harness_of(agent_id: &str) -> &str {
    agent_id.split('~').next().unwrap_or(agent_id)
}

fn is_real_agent(id: &str) -> bool {
    is_valid_agent_id(id) && harness_of(id) != "fake-agent"
}

fn is_valid_agent_id(id: &str) -> bool {
    if id.is_empty() || id.len() > 105 {
        return false;
    }
    let mut parts = id.split('~');
    let Some(harness) = parts.next() else {
        return false;
    };
    if !is_valid_harness_segment(harness) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(slug) => parts.next().is_none() && is_valid_slug_segment(slug),
    }
}

fn is_valid_harness_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_valid_slug_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 40
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn build_active_readers(added_agents: &[AddedAgentEntry]) -> Vec<ReaderSlot> {
    let mut slots = Vec::with_capacity(LOG_READERS.len() + added_agents.len());
    let mut seen: HashSet<&str> = HashSet::with_capacity(LOG_READERS.len() + added_agents.len());
    for &(base_id, has_for_agent) in LOG_READERS {
        if seen.insert(base_id) {
            slots.push(ReaderSlot {
                agent_id: base_id.to_owned(),
                shared_with: None,
            });
        }
        if !has_for_agent {
            continue;
        }
        for added in added_agents {
            let id = added.id.as_str();
            if id == base_id || harness_of(id) != base_id || !seen.insert(id) {
                continue;
            }
            slots.push(ReaderSlot {
                agent_id: added.id.clone(),
                shared_with: if added.shared_config {
                    Some(base_id.to_owned())
                } else {
                    None
                },
            });
        }
    }
    slots
}

// ---------------------------------------------------------------------------
// Filesystem validation (no creation, no mutation, no symlink/reparse traversal)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

enum SidecarState {
    Missing,
    File(u64),
}

fn inspect_sidecar(path: &Path) -> Result<SidecarState, &'static str> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(SidecarState::Missing),
        Err(_) => Err("request_failed"),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_file() {
                return Err("request_failed");
            }
            Ok(SidecarState::File(meta.len()))
        }
    }
}

fn locate_usage_db(profile: &Path) -> Result<Option<PathBuf>, &'static str> {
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

    let db_path = state_dir.join("usage.db");
    let wal_path = state_dir.join("usage.db-wal");
    let shm_path = state_dir.join("usage.db-shm");
    let journal_path = state_dir.join("usage.db-journal");

    let wal = inspect_sidecar(&wal_path)?;
    let shm = inspect_sidecar(&shm_path)?;
    let journal = inspect_sidecar(&journal_path)?;

    match fs::symlink_metadata(&db_path) {
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if !matches!(wal, SidecarState::Missing)
                || !matches!(shm, SidecarState::Missing)
                || !matches!(journal, SidecarState::Missing)
            {
                return Err("request_failed");
            }
            Ok(None)
        }
        Err(_) => Err("request_failed"),
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_file() || meta.len() == 0 {
                return Err("request_failed");
            }
            // Non-empty WAL without SHM or non-empty rollback journal requires write recovery.
            if let SidecarState::File(wal_len) = wal
                && wal_len > 0
                && matches!(shm, SidecarState::Missing)
            {
                return Err("request_failed");
            }
            if let SidecarState::File(journal_len) = journal
                && journal_len > 0
            {
                return Err("request_failed");
            }
            Ok(Some(db_path))
        }
    }
}

// ---------------------------------------------------------------------------
// Local timezone day boundaries
// ---------------------------------------------------------------------------

fn local_day_bounds_now() -> Result<(i64, i64), &'static str> {
    local_day_bounds_with(OffsetDateTime::now_utc(), local_offset)
}

// ---------------------------------------------------------------------------
// Read-only SQLite access and strict column validation
// ---------------------------------------------------------------------------

fn open_readonly_db(db_path: &Path) -> Result<Connection, &'static str> {
    let conn = super::read_database(db_path).map_err(|_| "request_failed")?;
    conn.execute_batch("PRAGMA busy_timeout = 250; PRAGMA query_only = ON;")
        .map_err(|_| "request_failed")?;

    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| "request_failed")?;
    if version != SCHEMA_VERSION {
        return Err("unsupported_version");
    }

    if !has_real_table(&conn, "usage")? || !has_real_table(&conn, "buckets")? {
        return Err("request_failed");
    }
    verify_buckets_schema(&conn)?;
    Ok(conn)
}

fn has_real_table(conn: &Connection, name: &str) -> Result<bool, &'static str> {
    let mut stmt = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")
        .map_err(|_| "request_failed")?;
    let mut rows = stmt.query(params![name]).map_err(|_| "request_failed")?;
    Ok(rows.next().map_err(|_| "request_failed")?.is_some())
}

fn verify_buckets_schema(conn: &Connection) -> Result<(), &'static str> {
    let mut stmt = conn
        .prepare("PRAGMA table_info(buckets)")
        .map_err(|_| "request_failed")?;
    let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
    let mut cols: HashSet<String> = HashSet::new();
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let name = read_strict_text(row, 1)?;
        cols.insert(name.to_owned());
    }
    for &required in REQUIRED_BUCKET_COLUMNS {
        if !cols.contains(required) {
            return Err("request_failed");
        }
    }
    Ok(())
}

fn read_strict_text<'a>(row: &'a rusqlite::Row<'_>, idx: usize) -> Result<&'a str, &'static str> {
    match row.get_ref(idx).map_err(|_| "request_failed")? {
        ValueRef::Text(bytes) => std::str::from_utf8(bytes).map_err(|_| "request_failed"),
        _ => Err("request_failed"),
    }
}

fn read_strict_i64(row: &rusqlite::Row<'_>, idx: usize) -> Result<i64, &'static str> {
    match row.get_ref(idx).map_err(|_| "request_failed")? {
        ValueRef::Integer(v) => Ok(v),
        _ => Err("request_failed"),
    }
}

fn read_strict_non_neg_u64(row: &rusqlite::Row<'_>, idx: usize) -> Result<u64, &'static str> {
    let v = read_strict_i64(row, idx)?;
    u64::try_from(v).map_err(|_| "request_failed")
}

fn read_strict_non_neg_f64(row: &rusqlite::Row<'_>, idx: usize) -> Result<f64, &'static str> {
    let v = match row.get_ref(idx).map_err(|_| "request_failed")? {
        ValueRef::Real(f) => f,
        ValueRef::Integer(i) => i as f64,
        _ => return Err("request_failed"),
    };
    if v.is_finite() && v >= 0.0 {
        Ok(v)
    } else {
        Err("request_failed")
    }
}

fn query_stats(conn: &Connection) -> Result<UsageStatsSummary, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT agent_id, source, SUM(rows + unknown_requests), MIN(quarter), \
                    MIN(rows), MIN(unknown_requests) \
             FROM buckets GROUP BY agent_id, source",
        )
        .map_err(|_| "request_failed")?;
    let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
    let mut summary = UsageStatsSummary::default();
    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let agent_id = read_strict_text(row, 0)?;
        let source = read_strict_text(row, 1)?;
        let count = read_strict_non_neg_u64(row, 2)?;
        let first_quarter = read_strict_i64(row, 3)?;
        let _min_rows = read_strict_non_neg_u64(row, 4)?;
        let _min_unknown = read_strict_non_neg_u64(row, 5)?;
        let first_ms = first_quarter
            .checked_mul(QUARTER_MS)
            .ok_or("request_failed")?;
        match source {
            "kettu" => {
                summary.recorded = true;
                summary.record_since = Some(
                    summary
                        .record_since
                        .map_or(first_ms, |prev| prev.min(first_ms)),
                );
                summary.kettu.insert(
                    agent_id.to_owned(),
                    LogStat {
                        rows: count,
                        first: first_ms,
                    },
                );
            }
            "log" => {
                summary.logs.insert(
                    agent_id.to_owned(),
                    LogStat {
                        rows: count,
                        first: first_ms,
                    },
                );
            }
            _ => return Err("request_failed"),
        }
    }
    Ok(summary)
}

fn query_today_totals(
    conn: &Connection,
    from_quarter: i64,
    to_quarter: i64,
) -> Result<DayTotals, &'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT model, reported, rows, input, output, reasoning, \
                    cache_read, cache_write, cache_write_1h, cost \
             FROM buckets \
             WHERE quarter >= ?1 AND quarter < ?2 AND source = 'kettu'",
        )
        .map_err(|_| "request_failed")?;
    let mut rows = stmt
        .query(params![from_quarter, to_quarter])
        .map_err(|_| "request_failed")?;

    let mut totals = DayTotals::default();
    let mut price_cache: HashMap<String, Option<&'static PriceEntry>> = HashMap::new();

    while let Some(row) = rows.next().map_err(|_| "request_failed")? {
        let model = read_strict_text(row, 0)?;
        let reported = read_strict_i64(row, 1)?;
        if reported != 0 && reported != 1 {
            return Err("request_failed");
        }
        let row_count = read_strict_non_neg_u64(row, 2)?;
        let input = read_strict_non_neg_u64(row, 3)?;
        let output = read_strict_non_neg_u64(row, 4)?;
        let reasoning = read_strict_non_neg_u64(row, 5)?;
        let cache_read = read_strict_non_neg_u64(row, 6)?;
        let cache_write = read_strict_non_neg_u64(row, 7)?;
        let cache_write_1h = read_strict_non_neg_u64(row, 8)?;
        if cache_write_1h > cache_write {
            return Err("request_failed");
        }
        let row_cost = read_strict_non_neg_f64(row, 9)?;

        let row_tokens = input
            .checked_add(output)
            .and_then(|v| v.checked_add(reasoning))
            .and_then(|v| v.checked_add(cache_read))
            .and_then(|v| v.checked_add(cache_write))
            .ok_or("request_failed")?;
        totals.total = totals
            .total
            .checked_add(row_tokens)
            .ok_or("request_failed")?;

        if reported == 1 {
            totals.cost = Some(totals.cost.unwrap_or(0.0) + row_cost);
            continue;
        }

        // Only parse and query the embedded pricing catalog when needed.
        if row_count == 0 && row_tokens == 0 {
            continue;
        }
        let price = if let Some(&cached) = price_cache.get(model) {
            cached
        } else {
            let resolved = price_for(model)?;
            price_cache.insert(model.to_owned(), resolved);
            resolved
        };

        if let Some(entry) = price {
            if row_count > 0 {
                let write_5m = cache_write - cache_write_1h;
                let hour_price = entry.cache_write_1h.unwrap_or(entry.cache_write);
                let est = (input as f64) * entry.input
                    + ((output + reasoning) as f64) * entry.output
                    + (cache_read as f64) * entry.cache_read
                    + (write_5m as f64) * entry.cache_write
                    + (cache_write_1h as f64) * hour_price;
                if !est.is_finite() || est < 0.0 {
                    return Err("request_failed");
                }
                totals.cost = Some(totals.cost.unwrap_or(0.0) + est);
            }
        } else {
            totals.unpriced = totals
                .unpriced
                .checked_add(row_tokens)
                .ok_or("request_failed")?;
        }
    }

    if let Some(c) = totals.cost
        && (!c.is_finite() || c < 0.0)
    {
        return Err("request_failed");
    }
    Ok(totals)
}
