//! Local external agent log scanner and transactional import orchestrator for desktop usage.
//!
//! Pre-flights database safety/schema and unsupported-harness presence on disk BEFORE any
//! database creation or mutation so failures never leave partial side effects.

mod antigravity;
mod claude;
mod codex;
mod extra_jsonl_readers;
mod jsonl_readers;
mod sqlite_readers;
pub(crate) mod stream;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use super::db::{UsageStore, preflight_rw_db_path};
use super::locations::{
    ReaderLocationEntry, ScanEnv, added_config_dir, deduplicate_reader_locations,
    exclude_paths_for, reader_locations, resolve_against_home,
};
use super::{LOG_READERS, ParsedSettings, harness_of, is_real_agent};

#[derive(Debug, Default, Clone)]
pub(super) struct LocalSyncReport {
    pub(super) latest_synced_at: Option<i64>,
    pub(super) found_agents: Vec<String>,
    pub(super) has_log_error: bool,
}

pub(super) fn is_supported_harness(harness: &str) -> bool {
    matches!(
        harness,
        "claude-code"
            | "codex"
            | "opencode"
            | "kilo"
            | "pi"
            | "omp"
            | "antigravity"
            | "gemini"
            | "copilot"
            | "codebuddy"
            | "deepseek"
            | "kimi"
            | "minimax"
            | "grok"
            | "qoder"
            | "qoder-cn"
            | "zcode"
            | "cline"
            | "qwen"
            | "goose"
            | "hermes"
            | "mistral-vibe"
            | "devin"
    )
}

fn any_location_exists(locations: &[String]) -> bool {
    for loc in locations {
        let p = Path::new(loc);
        let Ok(meta) = fs::metadata(p) else {
            continue;
        };
        if meta.is_file() {
            return true;
        }
        if meta.is_dir() && fs::read_dir(p).ok().and_then(|mut it| it.next()).is_some() {
            return true;
        }
    }
    false
}

fn any_location_present_dir_or_file(locations: &[String]) -> bool {
    locations.iter().any(|loc| fs::metadata(loc).is_ok())
}

fn is_supported_custom_file(harness: &str, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    match harness {
        "claude-code" | "codex" | "pi" | "omp" => {
            lower.ends_with(".jsonl") || lower.ends_with(".jsonl.zst")
        }
        "deepseek" => lower.ends_with(".jsonl") || lower.ends_with(".jsonl.zstd"),
        "copilot" | "codebuddy" | "qoder" | "qoder-cn" | "kimi" => lower.ends_with(".jsonl"),
        "qwen" => lower.ends_with(".jsonl") || lower.ends_with(".telemetry.json"),
        "gemini" | "grok" => lower.ends_with(".json") || lower.ends_with(".jsonl"),
        "cline" | "mistral-vibe" => lower.ends_with(".json"),
        "opencode" | "kilo" | "zcode" | "devin" | "minimax" | "goose" | "hermes" => {
            lower.ends_with(".db") || lower.ends_with(".sqlite")
        }
        "antigravity" => lower.ends_with(".db") || lower.ends_with(".jsonl"),
        _ => false,
    }
}

fn has_unsupported_custom_files(agent_id: &str, parsed: &ParsedSettings, env: &ScanEnv) -> bool {
    let Some(paths) = parsed.custom_log_paths.get(agent_id) else {
        return false;
    };
    let harness = harness_of(agent_id);
    for raw in paths {
        let resolved = resolve_against_home(&env.home, raw, env.is_windows);
        let p = Path::new(&resolved);
        if let Ok(meta) = fs::metadata(p)
            && meta.is_file()
            && !is_supported_custom_file(harness, p)
        {
            return true;
        }
    }
    false
}

fn has_supported_location_present(
    agent_id: &str,
    locs: &[String],
    parsed: &ParsedSettings,
    env: &ScanEnv,
) -> bool {
    if harness_of(agent_id) == "antigravity" {
        return antigravity::has_any_antigravity_source_dir(agent_id, parsed, env);
    }
    any_location_present_dir_or_file(locs)
}

fn peer_roots_for(harness: &str, parsed: &ParsedSettings, env: &ScanEnv) -> Vec<String> {
    let peer = match harness {
        "pi" => "omp",
        "omp" => "pi",
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for slot in &parsed.readers {
        if harness_of(&slot.agent_id) != peer {
            continue;
        }
        let chosen = added_config_dir(&parsed.added_agents, &slot.agent_id);
        let extra = parsed
            .custom_log_paths
            .get(&slot.agent_id)
            .map(Vec::as_slice);
        let excluded = exclude_paths_for(&slot.agent_id, parsed, env);
        out.extend(reader_locations(
            &slot.agent_id,
            env,
            chosen,
            extra,
            &excluded,
        ));
    }
    out
}

fn build_deduped_locations(
    parsed: &ParsedSettings,
    env: &ScanEnv,
) -> (HashMap<String, Vec<String>>, HashMap<String, String>) {
    let mut entries = Vec::new();
    let mut locs_by_agent = HashMap::new();
    for slot in &parsed.readers {
        if !is_real_agent(&slot.agent_id) || parsed.disabled_log_agents.contains(&slot.agent_id) {
            continue;
        }
        let chosen = added_config_dir(&parsed.added_agents, &slot.agent_id);
        let extra = parsed
            .custom_log_paths
            .get(&slot.agent_id)
            .map(Vec::as_slice);
        let excluded = exclude_paths_for(&slot.agent_id, parsed, env);
        let locations = reader_locations(&slot.agent_id, env, chosen, extra, &excluded);
        locs_by_agent.insert(slot.agent_id.clone(), locations.clone());
        entries.push(ReaderLocationEntry {
            agent_id: slot.agent_id.clone(),
            locations,
        });
    }
    let dedupe = deduplicate_reader_locations(&entries, &env.home, env.is_windows);
    let mut shared_with = dedupe.shared_with;
    for slot in &parsed.readers {
        if let Some(ref owner) = slot.shared_with {
            shared_with
                .entry(slot.agent_id.clone())
                .or_insert_with(|| owner.clone());
        }
    }
    (locs_by_agent, shared_with)
}

fn scan_one_supported_agent(
    store: &mut UsageStore,
    agent_id: &str,
    roots: &[String],
    parsed: &ParsedSettings,
    env: &ScanEnv,
    now_ms: i64,
) -> Result<(bool, bool), &'static str> {
    match harness_of(agent_id) {
        "claude-code" => {
            claude::scan_claude(store, agent_id, roots, &env.home, env.is_windows, now_ms)
        }
        "codex" => codex::scan_codex(store, agent_id, roots, now_ms),
        "opencode" => {
            sqlite_readers::scan_opencode_store(store, "opencode", agent_id, roots, now_ms)
        }
        "kilo" => sqlite_readers::scan_opencode_store(store, "kilo", agent_id, roots, now_ms),
        "zcode" => sqlite_readers::scan_zcode(store, agent_id, roots, now_ms),
        "devin" => sqlite_readers::scan_devin(store, agent_id, roots, now_ms),
        "pi" => {
            let peers = peer_roots_for("pi", parsed, env);
            jsonl_readers::scan_pi_or_omp(
                store,
                agent_id,
                false,
                roots,
                &peers,
                &env.home,
                env.is_windows,
                now_ms,
            )
        }
        "omp" => {
            let peers = peer_roots_for("omp", parsed, env);
            jsonl_readers::scan_pi_or_omp(
                store,
                agent_id,
                true,
                roots,
                &peers,
                &env.home,
                env.is_windows,
                now_ms,
            )
        }
        "gemini" => {
            jsonl_readers::scan_gemini(store, agent_id, roots, &env.home, env.is_windows, now_ms)
        }
        "copilot" => {
            jsonl_readers::scan_copilot(store, agent_id, roots, &env.home, env.is_windows, now_ms)
        }
        "codebuddy" => {
            jsonl_readers::scan_codebuddy(store, agent_id, roots, &env.home, env.is_windows, now_ms)
        }
        "qoder" => jsonl_readers::scan_qoder(
            store,
            "qoder",
            agent_id,
            roots,
            &env.home,
            env.is_windows,
            now_ms,
        ),
        "qoder-cn" => jsonl_readers::scan_qoder(
            store,
            "qoder-cn",
            agent_id,
            roots,
            &env.home,
            env.is_windows,
            now_ms,
        ),
        "grok" => {
            jsonl_readers::scan_grok(store, agent_id, roots, &env.home, env.is_windows, now_ms)
        }
        "mistral-vibe" => jsonl_readers::scan_mistral_vibe(
            store,
            agent_id,
            roots,
            &env.home,
            env.is_windows,
            now_ms,
        ),
        "antigravity" => antigravity::scan_antigravity(store, agent_id, parsed, env, now_ms),
        "deepseek" => extra_jsonl_readers::scan_deepseek(
            store,
            agent_id,
            roots,
            &env.home,
            env.is_windows,
            now_ms,
        ),
        "cline" => extra_jsonl_readers::scan_cline(
            store,
            agent_id,
            roots,
            &env.home,
            env.is_windows,
            now_ms,
        ),
        "qwen" => extra_jsonl_readers::scan_qwen(
            store,
            agent_id,
            roots,
            &env.home,
            env.is_windows,
            now_ms,
        ),
        "kimi" => extra_jsonl_readers::scan_kimi(
            store,
            agent_id,
            roots,
            &env.home,
            env.is_windows,
            now_ms,
        ),
        "minimax" => sqlite_readers::scan_minimax(store, agent_id, roots, env.is_windows, now_ms),
        "goose" => sqlite_readers::scan_goose(store, agent_id, roots, env.is_windows, now_ms),
        "hermes" => sqlite_readers::scan_hermes(store, agent_id, roots, env.is_windows, now_ms),
        _ => Err("unsupported_op"),
    }
}

/// Performs a full local external-log sync for all enabled, non-shared readers.
///
/// Pre-flights DB schema/safety and checks whether any unsupported harness or
/// custom file format is configured BEFORE creating or mutating `<profile>/state/usage.db`.
pub(super) fn sync_local_logs_with(
    profile: &Path,
    parsed: &ParsedSettings,
    env: &ScanEnv,
    now_ms: i64,
) -> Result<LocalSyncReport, &'static str> {
    if !parsed.from_computer {
        return Ok(LocalSyncReport::default());
    }

    // 1. Pre-flight DB path/schema before any mutation.
    let (_db_path, db_exists) = preflight_rw_db_path(profile)?;

    // 2. Resolve and deduplicate locations across active readers.
    let (locs_by_agent, shared_with) = build_deduped_locations(parsed, env);

    // 3. Pre-flight unsupported harnesses & genuinely unsupported custom files BEFORE mutation.
    for (id, raw_paths) in &parsed.custom_log_paths {
        if !is_real_agent(id) || parsed.disabled_log_agents.contains(id) {
            continue;
        }
        if !is_supported_harness(harness_of(id)) {
            let resolved: Vec<String> = raw_paths
                .iter()
                .map(|raw| resolve_against_home(&env.home, raw, env.is_windows))
                .collect();
            if any_location_exists(&resolved) {
                return Err("unsupported_op");
            }
        } else if has_unsupported_custom_files(id, parsed, env) {
            return Err("unsupported_op");
        }
    }

    let mut active_supported: Vec<(String, Vec<String>)> = Vec::new();
    let mut any_supported_present = false;
    for slot in &parsed.readers {
        let id = &slot.agent_id;
        if !is_real_agent(id)
            || parsed.disabled_log_agents.contains(id)
            || shared_with.contains_key(id)
        {
            continue;
        }
        let locs = locs_by_agent.get(id).cloned().unwrap_or_default();
        if !is_supported_harness(harness_of(id)) {
            if any_location_exists(&locs) {
                return Err("unsupported_op");
            }
            continue;
        }
        if has_supported_location_present(id, &locs, parsed, env) {
            any_supported_present = true;
        }
        active_supported.push((id.clone(), locs));
    }

    if !any_supported_present && !db_exists {
        return Ok(LocalSyncReport {
            latest_synced_at: Some(now_ms),
            found_agents: Vec::new(),
            has_log_error: false,
        });
    }

    let Some(mut store) = UsageStore::open(profile, any_supported_present)? else {
        return Ok(LocalSyncReport {
            latest_synced_at: Some(now_ms),
            found_agents: Vec::new(),
            has_log_error: false,
        });
    };

    let mut report = LocalSyncReport {
        latest_synced_at: Some(now_ms),
        found_agents: Vec::new(),
        has_log_error: false,
    };
    let mut found_seen = HashSet::new();

    for (agent_id, locs) in &active_supported {
        let (found, errored) =
            scan_one_supported_agent(&mut store, agent_id, locs, parsed, env, now_ms)?;
        if errored {
            report.has_log_error = true;
        }
        if found {
            if found_seen.insert(agent_id.as_str()) {
                report.found_agents.push(agent_id.clone());
            }
            let _ = store.settle_hidden(agent_id)?;
        }
    }

    let _ = store.settle_all()?;
    store.checkpoint_passive();
    Ok(report)
}

/// Clears `source = 'kettu'` recorded usage rows without creating a database when missing.
pub(super) fn clear_local_record(profile: &Path) -> Result<(), &'static str> {
    let (_db_path, exists) = preflight_rw_db_path(profile)?;
    if !exists {
        return Ok(());
    }
    let Some(mut store) = UsageStore::open(profile, false)? else {
        return Ok(());
    };
    store.clear_record()?;
    store.checkpoint_passive();
    Ok(())
}

/// Forgets an agent's imported log history and re-scans its local logs from scratch.
/// Enforces `live-settings.ts` pre-conditions and pre-flights before any mutation.
pub(super) fn reimport_local_agent_with(
    profile: &Path,
    parsed: &ParsedSettings,
    agent_id: &str,
    env: &ScanEnv,
    now_ms: i64,
) -> Result<(), &'static str> {
    if !parsed.from_computer || !is_real_agent(agent_id) {
        return Err("invalid_request");
    }
    if parsed.disabled_log_agents.contains(agent_id) {
        return Err("invalid_request");
    }
    let Some(slot) = parsed.readers.iter().find(|r| r.agent_id == agent_id) else {
        return Err("invalid_request");
    };
    if slot.shared_with.is_some() {
        return Err("invalid_request");
    }

    let (locs_by_agent, shared_with) = build_deduped_locations(parsed, env);
    if shared_with.contains_key(agent_id) {
        return Err("invalid_request");
    }

    // Pre-flight DB and reader support BEFORE any mutation.
    let (_db_path, _exists) = preflight_rw_db_path(profile)?;
    let harness = harness_of(agent_id);
    if !is_supported_harness(harness) || has_unsupported_custom_files(agent_id, parsed, env) {
        return Err("unsupported_op");
    }

    let locs = locs_by_agent.get(agent_id).cloned().unwrap_or_default();
    let has_files = has_supported_location_present(agent_id, &locs, parsed, env);
    if !has_files {
        return Err("invalid_request");
    }

    let Some(mut store) = UsageStore::open(profile, true)? else {
        return Err("request_failed");
    };
    let has_for_agent = LOG_READERS
        .iter()
        .find(|&&(base, _)| base == harness)
        .is_some_and(|&(_, flag)| flag);
    let include_added = !agent_id.contains('~') && !has_for_agent;

    store.remove_logs(agent_id, include_added)?;
    let (found, errored) =
        scan_one_supported_agent(&mut store, agent_id, &locs, parsed, env, now_ms)?;
    if found {
        let _ = store.settle_hidden(agent_id)?;
    }
    let _ = store.settle_all()?;
    store.checkpoint_passive();
    if errored {
        return Err("request_failed");
    }
    Ok(())
}
