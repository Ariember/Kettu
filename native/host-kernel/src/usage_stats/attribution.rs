//! Usage source attribution, cross-instance ownership transitions, project merging,
//! and usage totals aggregation.

use std::collections::{HashMap, HashSet};

use napi_derive::napi;

use crate::usage_stats::pricing::harness_of;

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeSourceStatsInput {
    pub agent_id: String,
    pub source: String,
    pub rows: Option<f64>,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeLogStateEntry {
    pub agent_id: String,
    pub found: Option<bool>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeResolveSourcesInput {
    pub scope: String,
    pub from_computer: bool,
    pub disabled_log_agents: Vec<String>,
    pub shared_with: HashMap<String, String>,
    pub logs: Vec<NativeLogStateEntry>,
    pub stats: Vec<NativeSourceStatsInput>,
    /// Base reader agent IDs that are currently active.
    pub base_readers: Vec<String>,
    /// Base reader agent IDs that expose `forAgent` dynamic per-instance readers.
    pub dynamic_base_readers: Vec<String>,
}

struct SourcesContext<'a> {
    from_computer: bool,
    disabled: HashSet<&'a str>,
    shared_with: &'a HashMap<String, String>,
    logs: HashMap<&'a str, Option<bool>>,
    log_stat_agents: HashSet<&'a str>,
    log_stat_harnesses: HashSet<&'a str>,
    base_readers: HashSet<&'a str>,
    dynamic_base_readers: HashSet<&'a str>,
}

fn has_log_rows(ctx: &SourcesContext<'_>, agent_id: &str) -> bool {
    let harness = harness_of(agent_id);
    let has_reader = ctx.logs.contains_key(agent_id) || ctx.base_readers.contains(harness);
    let shared = has_reader && !ctx.dynamic_base_readers.contains(harness);
    ctx.log_stat_agents.contains(agent_id) || (shared && ctx.log_stat_harnesses.contains(harness))
}

fn counts_logs_inner(
    ctx: &SourcesContext<'_>,
    agent_id: &str,
    visited: &mut HashSet<String>,
) -> bool {
    if !ctx.from_computer || ctx.disabled.contains(agent_id) {
        return false;
    }
    if let Some(owner) = ctx.shared_with.get(agent_id) {
        if !visited.insert(agent_id.to_string()) {
            return false;
        }
        return counts_logs_inner(ctx, owner, visited);
    }
    if let Some(&found) = ctx.logs.get(agent_id) {
        return found != Some(false) && has_log_rows(ctx, agent_id);
    }
    let base = harness_of(agent_id);
    if base == agent_id || ctx.disabled.contains(base) || !ctx.base_readers.contains(base) {
        return false;
    }
    if ctx.dynamic_base_readers.contains(base) {
        return has_log_rows(ctx, agent_id);
    }
    match ctx.logs.get(base) {
        Some(Some(false)) | None => false,
        Some(Some(true)) | Some(None) => has_log_rows(ctx, agent_id),
    }
}

#[napi]
pub fn usage_resolve_sources(input: NativeResolveSourcesInput) -> HashMap<String, String> {
    let log_stat_agents: HashSet<&str> = input
        .stats
        .iter()
        .filter(|s| s.source == "log" && s.rows.unwrap_or(1.0) > 0.0)
        .map(|s| s.agent_id.as_str())
        .collect();
    let log_stat_harnesses: HashSet<&str> =
        log_stat_agents.iter().map(|id| harness_of(id)).collect();
    let ctx = SourcesContext {
        from_computer: input.from_computer,
        disabled: input
            .disabled_log_agents
            .iter()
            .map(String::as_str)
            .collect(),
        shared_with: &input.shared_with,
        logs: input
            .logs
            .iter()
            .map(|entry| (entry.agent_id.as_str(), entry.found))
            .collect(),
        log_stat_agents,
        log_stat_harnesses,
        base_readers: input.base_readers.iter().map(String::as_str).collect(),
        dynamic_base_readers: input
            .dynamic_base_readers
            .iter()
            .map(String::as_str)
            .collect(),
    };

    let mut agent_ids: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for s in &input.stats {
        if seen.insert(s.agent_id.as_str()) {
            agent_ids.push(s.agent_id.as_str());
        }
    }
    for entry in &input.logs {
        if !input.shared_with.contains_key(&entry.agent_id) && seen.insert(entry.agent_id.as_str())
        {
            agent_ids.push(entry.agent_id.as_str());
        }
    }

    let is_computer = input.scope == "computer";
    let mut out = HashMap::with_capacity(agent_ids.len());
    for agent_id in agent_ids {
        let mut visited = HashSet::new();
        let use_log = is_computer && counts_logs_inner(&ctx, agent_id, &mut visited);
        out.insert(
            agent_id.to_string(),
            if use_log { "log" } else { "kettu" }.to_string(),
        );
    }
    out
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeDedupeDiffInput {
    pub active_readers: Vec<String>,
    pub prev_shared_with: HashMap<String, String>,
    pub next_shared_with: HashMap<String, String>,
    pub prev_canonical_keys: HashMap<String, Vec<String>>,
    pub next_canonical_keys: HashMap<String, Vec<String>>,
    pub stats: Vec<NativeSourceStatsInput>,
}

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone)]
pub struct NativeDedupeDiffOutput {
    pub changed_locations: Vec<String>,
    pub unshared: Vec<String>,
    pub reset_logs: Vec<String>,
    pub pending_full_scan_add: Vec<String>,
    pub pending_full_scan_remove: Vec<String>,
    pub shared_changed: bool,
}

#[napi]
pub fn usage_compute_dedupe_diff(input: NativeDedupeDiffInput) -> NativeDedupeDiffOutput {
    let log_stat_agents: HashSet<&str> = input
        .stats
        .iter()
        .filter(|s| s.source == "log")
        .map(|s| s.agent_id.as_str())
        .collect();

    let mut changed_locations = Vec::new();
    let mut unshared = Vec::new();
    let mut reset_logs_set: HashSet<String> = input.next_shared_with.keys().cloned().collect();
    let mut pending_full_scan_add = Vec::new();
    let mut pending_full_scan_remove = Vec::new();

    for id in &input.active_readers {
        let prev_keys = input.prev_canonical_keys.get(id);
        let next_keys = input.next_canonical_keys.get(id);
        let was_shared = input.prev_shared_with.contains_key(id);
        let is_shared = input.next_shared_with.contains_key(id);

        let Some(next_keys) = next_keys else {
            pending_full_scan_remove.push(id.clone());
            if was_shared || prev_keys.is_some() {
                reset_logs_set.insert(id.clone());
            }
            continue;
        };

        if was_shared && !is_shared {
            unshared.push(id.clone());
            pending_full_scan_add.push(id.clone());
        } else if !was_shared && is_shared {
            if let Some(owner) = input.next_shared_with.get(id)
                && (prev_keys.is_some() || log_stat_agents.contains(id.as_str()))
            {
                pending_full_scan_add.push(owner.clone());
            }
        } else if !is_shared
            && let Some(prev) = prev_keys
            && prev != next_keys
        {
            changed_locations.push(id.clone());
        }
    }

    let shared_changed = input.prev_shared_with != input.next_shared_with;
    let reset_logs = reset_logs_set.into_iter().collect();

    NativeDedupeDiffOutput {
        changed_locations,
        unshared,
        reset_logs,
        pending_full_scan_add,
        pending_full_scan_remove,
        shared_changed,
    }
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeProjectUsage {
    pub agent_id: String,
    pub project: Option<String>,
    pub scratch: bool,
    pub plugin: Option<String>,
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub requests: f64,
    pub unknown_requests: Option<f64>,
    pub turns: f64,
    pub cost: Option<f64>,
    pub unpriced_tokens: f64,
    pub cache_saved: f64,
}

#[napi]
pub fn usage_merge_projects(rows: Vec<NativeProjectUsage>) -> Vec<NativeProjectUsage> {
    let mut merged: Vec<NativeProjectUsage> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    for row in rows {
        let key = format!("{}\0{}", row.agent_id, row.project.as_deref().unwrap_or(""));
        if let Some(&idx) = index.get(&key) {
            let known = &mut merged[idx];
            known.requests += row.requests;
            known.unknown_requests =
                Some(known.unknown_requests.unwrap_or(0.0) + row.unknown_requests.unwrap_or(0.0));
            known.turns += row.turns;
            known.cost = match (known.cost, row.cost) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
            };
            known.unpriced_tokens += row.unpriced_tokens;
            known.cache_saved += row.cache_saved;
            known.input += row.input;
            known.output += row.output;
            known.reasoning += row.reasoning;
            known.cache_read += row.cache_read;
            known.cache_write += row.cache_write;
        } else {
            let idx = merged.len();
            index.insert(key, idx);
            merged.push(row);
        }
    }

    merged
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeAgentTokenParts {
    pub agent_id: String,
    pub input: f64,
    pub output: f64,
    pub reasoning: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub requests: f64,
    pub unknown_requests: Option<f64>,
    pub turns: f64,
    pub cost: Option<f64>,
    pub unpriced_tokens: f64,
    pub cache_saved: f64,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeUsageTotal {
    pub total: f64,
    pub by_agent: HashMap<String, f64>,
    pub requests: f64,
    pub unknown_requests: Option<f64>,
    pub turns: f64,
    pub cost: Option<f64>,
    pub unpriced_tokens: f64,
    pub cache_saved: f64,
}

#[napi]
pub fn usage_aggregate_totals(rows: Vec<NativeAgentTokenParts>) -> NativeUsageTotal {
    let mut by_agent: HashMap<String, f64> = HashMap::new();
    let mut total = 0.0;
    let mut requests = 0.0;
    let mut unknown_requests = 0.0;
    let mut turns = 0.0;
    let mut cost: Option<f64> = None;
    let mut unpriced_tokens = 0.0;
    let mut cache_saved = 0.0;

    for row in rows {
        let tokens = row.input + row.output + row.reasoning + row.cache_read + row.cache_write;
        *by_agent.entry(row.agent_id).or_insert(0.0) += tokens;
        total += tokens;
        requests += row.requests;
        unknown_requests += row.unknown_requests.unwrap_or(0.0);
        turns += row.turns;
        unpriced_tokens += row.unpriced_tokens;
        cache_saved += row.cache_saved;
        if let Some(c) = row.cost {
            cost = Some(cost.unwrap_or(0.0) + c);
        }
    }

    NativeUsageTotal {
        total,
        by_agent,
        requests,
        unknown_requests: Some(unknown_requests),
        turns,
        cost,
        unpriced_tokens,
        cache_saved,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_shared_and_disabled_sources() {
        let mut shared_with = HashMap::new();
        shared_with.insert(
            "claude-code~extra".to_string(),
            "claude-code~work".to_string(),
        );
        let sources = usage_resolve_sources(NativeResolveSourcesInput {
            scope: "computer".to_string(),
            from_computer: true,
            disabled_log_agents: vec!["claude-code".to_string()],
            shared_with,
            logs: vec![
                NativeLogStateEntry {
                    agent_id: "claude-code".to_string(),
                    found: None,
                },
                NativeLogStateEntry {
                    agent_id: "claude-code~work".to_string(),
                    found: Some(true),
                },
                NativeLogStateEntry {
                    agent_id: "claude-code~extra".to_string(),
                    found: None,
                },
            ],
            stats: vec![
                NativeSourceStatsInput {
                    agent_id: "claude-code~work".to_string(),
                    source: "log".to_string(),
                    rows: Some(1.0),
                },
                NativeSourceStatsInput {
                    agent_id: "claude-code~extra".to_string(),
                    source: "kettu".to_string(),
                    rows: Some(1.0),
                },
            ],
            base_readers: vec!["claude-code".to_string()],
            dynamic_base_readers: vec!["claude-code".to_string()],
        });
        assert_eq!(
            sources.get("claude-code").map(String::as_str),
            Some("kettu")
        );
        assert_eq!(
            sources.get("claude-code~work").map(String::as_str),
            Some("log")
        );
        assert_eq!(
            sources.get("claude-code~extra").map(String::as_str),
            Some("log")
        );
    }
}
