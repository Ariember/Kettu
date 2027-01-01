//! Local Rust implementation of the desktop `usage` service (`status`, `saveQuotaPrefs`,
//! `load`, cached quotas, explicit live quota refresh for supported external HTTP providers and
//! installed CLIs, and delegation for unsupported hosts or log scans).
//!
//! Uses a single sequential SQLite primary-key scan over `buckets` with integer-interned
//! agent/model/project keys and cached pricing/project lookup so multi-year `all` snapshots
//! stay fast and bounded in memory with minimal heap allocations.

mod live;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset};

use super::locations::ScanEnv;
use super::prefs::{
    WireUsageQuotaPrefs, has_forbidden_chars, is_valid_source_key, parse_save_request,
    read_quota_prefs, write_quota_prefs,
};
use super::pricing::{PriceEntry, canonical_model, price_for, prices_as_of};
use super::profile_meta::{ProfileMeta, sort_agent_ids};
use super::scan::{LocalSyncReport, sync_local_logs_with};
use super::time_ranges::{
    CLOCK_DAYS, ClockZone, CompareKind, DAY_MS, DayRange, MAX_USAGE_DAYS, RangeKind, add_days_with,
    clock_zones_with, comparison_with, day_of_with, day_starts_with, heatmap_range_with,
    hour_starts_with, is_one_local_day_with, local_offset, now_ms, range_of_with,
};
use super::{
    LOG_READERS, ParsedSettings, QUARTER_MS, UsageStatsSummary, harness_of, is_real_agent,
    locate_usage_db, open_readonly_db, parse_settings, query_stats, read_strict_i64,
    read_strict_non_neg_f64, read_strict_non_neg_u64, read_strict_text,
};

const MAX_MODEL_CHARS: usize = 512;
const MAX_PROJECT_CHARS: usize = 32_768;
const MAX_ARRAY_ITEMS: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UsageScope {
    Computer,
    Kettu,
}

impl UsageScope {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "computer" => Some(Self::Computer),
            "kettu" => Some(Self::Kettu),
            _ => None,
        }
    }

    fn as_wire(self) -> &'static str {
        match self {
            Self::Computer => "computer",
            Self::Kettu => "kettu",
        }
    }
}

struct ParsedLoadRequest {
    is_sync: bool,
    range: RangeKind,
    raw_from: Option<i64>,
    raw_to: Option<i64>,
    scope: UsageScope,
    model: Option<String>,
    project: Option<String>,
    first_day: u8,
}

enum ParsedServiceRequest {
    Status,
    CachedLimits(&'static str),
    RefreshLimits {
        agent_id: Option<String>,
    },
    RefreshExternalQuotas {
        source_key: Option<String>,
        force: bool,
    },
    SaveQuotaPrefs(WireUsageQuotaPrefs),
    Load(ParsedLoadRequest),
}

// ---------------------------------------------------------------------------
// Wire output structures matching `native/desktop/preview/live-usage.ts`
// ---------------------------------------------------------------------------

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireTokenParts {
    input: u64,
    output: u64,
    reasoning: u64,
    cache_read: u64,
    cache_write: u64,
    requests: u64,
    #[serde(skip_serializing_if = "is_zero_u64")]
    unknown_requests: u64,
    turns: u64,
    cost: Option<f64>,
    unpriced_tokens: u64,
    cache_saved: f64,
}

impl WireTokenParts {
    fn add_bucket(
        &mut self,
        row: &BucketMetrics,
        use_model_turns: bool,
    ) -> Result<(), &'static str> {
        self.input = self.input.checked_add(row.input).ok_or("request_failed")?;
        self.output = self
            .output
            .checked_add(row.output)
            .ok_or("request_failed")?;
        self.reasoning = self
            .reasoning
            .checked_add(row.reasoning)
            .ok_or("request_failed")?;
        self.cache_read = self
            .cache_read
            .checked_add(row.cache_read)
            .ok_or("request_failed")?;
        self.cache_write = self
            .cache_write
            .checked_add(row.cache_write)
            .ok_or("request_failed")?;
        self.requests = self
            .requests
            .checked_add(row.requests)
            .ok_or("request_failed")?;
        self.unknown_requests = self
            .unknown_requests
            .checked_add(row.unknown_requests)
            .ok_or("request_failed")?;
        let turns_add = if use_model_turns {
            row.model_turns
        } else {
            row.turns
        };
        self.turns = self.turns.checked_add(turns_add).ok_or("request_failed")?;
        self.unpriced_tokens = self
            .unpriced_tokens
            .checked_add(row.unpriced_tokens)
            .ok_or("request_failed")?;
        self.cache_saved += row.cache_saved;
        if let Some(c) = row.cost {
            self.cost = Some(self.cost.unwrap_or(0.0) + c);
        }
        Ok(())
    }

    fn finalize(&mut self) -> Result<(), &'static str> {
        if let Some(c) = self.cost
            && (!c.is_finite() || c < 0.0)
        {
            return Err("request_failed");
        }
        if !self.cache_saved.is_finite() || self.cache_saved < 0.0 {
            self.cache_saved = 0.0;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireDayUsage {
    day: usize,
    agent_id: String,
    #[serde(flatten)]
    parts: WireTokenParts,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireHourUsage {
    hour: u32,
    agent_id: String,
    #[serde(flatten)]
    parts: WireTokenParts,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireModelUsage {
    agent_id: String,
    model: String,
    #[serde(flatten)]
    parts: WireTokenParts,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireProjectUsage {
    agent_id: String,
    project: Option<String>,
    name: Option<String>,
    scratch: bool,
    #[serde(flatten)]
    parts: WireTokenParts,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireUsageSummary {
    days: Vec<WireDayUsage>,
    clock: Vec<WireHourUsage>,
    models: Vec<WireModelUsage>,
    projects: Vec<WireProjectUsage>,
    sources: BTreeMap<String, &'static str>,
    first: Option<i64>,
    agents: Vec<String>,
    prices_as_of: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireUsageStatus {
    from_computer: bool,
    scanning: Option<()>,
    record_since: Option<i64>,
    unavailable: bool,
    latest_synced_at: Option<i64>,
    found_agents: Vec<String>,
    log_earliest: Option<i64>,
    has_log_error: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WireUsageSnapshot {
    action: &'static str,
    generated_at: i64,
    today: i64,
    range: &'static str,
    scope: &'static str,
    range_from: i64,
    range_to: i64,
    clock_from: i64,
    clock_to: i64,
    compare_kind: &'static str,
    compare_from: i64,
    compare_to: i64,
    starts: Vec<i64>,
    hour_starts: Option<Vec<i64>>,
    summary: WireUsageSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    recent_days: Option<Vec<WireDayUsage>>,
    hours_summary: Option<WireUsageSummary>,
    same_time_summary: Option<WireUsageSummary>,
    status: WireUsageStatus,
    limits: Vec<live::WirePlanCardOut>,
    external_quotas: live::WireExternalQuotasOut,
    quota_prefs: WireUsageQuotaPrefs,
    unreported_agents: Vec<String>,
    agent_names: BTreeMap<String, String>,
}

// ---------------------------------------------------------------------------
// Strict request parsing (parity with `UsageService.parseRequest`)
// ---------------------------------------------------------------------------

fn parse_safe_nonneg_i64(val: &Value) -> Option<i64> {
    let n = val.as_f64()?;
    if !n.is_finite() || n < 0.0 || n > 9_007_199_254_740_991.0 || n.fract() != 0.0 {
        return None;
    }
    Some(n as i64)
}

fn parse_request(data: &Value) -> Result<ParsedServiceRequest, &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    let Some(action) = obj.get("action").and_then(Value::as_str) else {
        return Err("invalid_request");
    };

    match action {
        "status" => {
            if obj.len() != 1 {
                return Err("unexpected_field");
            }
            Ok(ParsedServiceRequest::Status)
        }
        "limits" => {
            for key in obj.keys() {
                if !matches!(key.as_str(), "action" | "refresh" | "agentId") {
                    return Err("unexpected_field");
                }
            }
            if let Some(refresh) = obj.get("refresh")
                && !refresh.is_boolean()
            {
                return Err("invalid_request");
            }
            let mut parsed_agent_id = None;
            if let Some(agent_id) = obj.get("agentId") {
                let Some(s) = agent_id.as_str() else {
                    return Err("invalid_request");
                };
                if !is_real_agent(s) {
                    return Err("invalid_request");
                }
                parsed_agent_id = Some(s.to_owned());
            }
            Ok(if data["refresh"] == true {
                ParsedServiceRequest::RefreshLimits {
                    agent_id: parsed_agent_id,
                }
            } else {
                ParsedServiceRequest::CachedLimits("limits")
            })
        }
        "externalQuotas" => {
            if obj.len() != 1 {
                return Err("unexpected_field");
            }
            Ok(ParsedServiceRequest::CachedLimits("externalQuotas"))
        }
        "refreshExternalQuotas" => {
            for key in obj.keys() {
                if !matches!(key.as_str(), "action" | "sourceKey" | "force") {
                    return Err("unexpected_field");
                }
            }
            let mut parsed_source_key = None;
            if let Some(sk) = obj.get("sourceKey") {
                let Some(s) = sk.as_str() else {
                    return Err("invalid_request");
                };
                if !is_valid_source_key(s) {
                    return Err("invalid_request");
                }
                parsed_source_key = Some(s.to_owned());
            }
            let mut force = false;
            if let Some(f) = obj.get("force") {
                let Some(b) = f.as_bool() else {
                    return Err("invalid_request");
                };
                force = b;
            }
            Ok(ParsedServiceRequest::RefreshExternalQuotas {
                source_key: parsed_source_key,
                force,
            })
        }
        "saveQuotaPrefs" => Ok(ParsedServiceRequest::SaveQuotaPrefs(parse_save_request(
            obj,
        )?)),
        "load" | "sync" => {
            for key in obj.keys() {
                if !matches!(
                    key.as_str(),
                    "action" | "range" | "from" | "to" | "scope" | "model" | "project" | "firstDay"
                ) {
                    return Err("unexpected_field");
                }
            }
            let Some(range_str) = obj.get("range").and_then(Value::as_str) else {
                return Err("invalid_request");
            };
            let Some(range) = RangeKind::parse(range_str) else {
                return Err("invalid_request");
            };

            let (raw_from, raw_to) = if range == RangeKind::Custom {
                let from = obj
                    .get("from")
                    .and_then(parse_safe_nonneg_i64)
                    .ok_or("invalid_request")?;
                let to = obj
                    .get("to")
                    .and_then(parse_safe_nonneg_i64)
                    .ok_or("invalid_request")?;
                (Some(from), Some(to))
            } else {
                if obj.contains_key("from") || obj.contains_key("to") {
                    return Err("unexpected_field");
                }
                (None, None)
            };

            let scope = match obj.get("scope") {
                None => UsageScope::Computer,
                Some(v) => v
                    .as_str()
                    .and_then(UsageScope::parse)
                    .ok_or("invalid_request")?,
            };

            let model = match obj.get("model") {
                None => None,
                Some(v) => {
                    let s = v.as_str().ok_or("invalid_request")?;
                    if s.encode_utf16().count() > MAX_MODEL_CHARS || has_forbidden_chars(s) {
                        return Err("invalid_request");
                    }
                    Some(s.to_owned())
                }
            };

            let project = match obj.get("project") {
                None => None,
                Some(v) => {
                    let s = v.as_str().ok_or("invalid_request")?;
                    if s.encode_utf16().count() > MAX_PROJECT_CHARS || has_forbidden_chars(s) {
                        return Err("invalid_request");
                    }
                    Some(s.to_owned())
                }
            };

            let first_day = match obj.get("firstDay") {
                None => 1u8,
                Some(v) => {
                    let n = parse_safe_nonneg_i64(v).ok_or("invalid_request")?;
                    if n > 6 {
                        return Err("invalid_request");
                    }
                    n as u8
                }
            };

            Ok(ParsedServiceRequest::Load(ParsedLoadRequest {
                is_sync: action == "sync",
                range,
                raw_from,
                raw_to,
                scope,
                model,
                project,
                first_day,
            }))
        }
        _ => Err("unsupported_op"),
    }
}

// ---------------------------------------------------------------------------
// Public service entrypoint
// ---------------------------------------------------------------------------

/// Only confirmed official readings belong to the scheduler. The displayed cards
/// can also contain old snapshots and merged provider quotas.
#[derive(Debug, PartialEq)]
pub struct Refresh {
    pub response: Value,
    readings: Vec<(String, Vec<super::super::schedules::PlanLimit>)>,
}

impl Refresh {
    /// Run on the profile owner so a lifted pause can launch waiting work.
    pub fn apply(
        self,
        profile: &Path,
        now: i64,
        mut dispatch: impl FnMut(
            super::super::schedules::DispatchTickResult,
        ) -> Result<(), &'static str>,
    ) -> Result<Value, &'static str> {
        for (agent, limits) in self.readings {
            dispatch(super::super::schedules::update_agent_limits(
                profile, &agent, limits, now,
            )?)?;
        }
        Ok(self.response)
    }
}

pub fn refresh(profile: &Path, raw: &Value, data: &Value) -> Result<Refresh, &'static str> {
    refresh_request(profile, raw, parse_request(data)?, now_ms()?)
}

fn refresh_request(
    profile: &Path,
    raw: &Value,
    request: ParsedServiceRequest,
    now: i64,
) -> Result<Refresh, &'static str> {
    match request {
        ParsedServiceRequest::RefreshLimits { agent_id } => {
            live::handle_refresh_limits(profile, raw, agent_id.as_deref(), now)
        }
        ParsedServiceRequest::RefreshExternalQuotas { source_key, force } => Ok(Refresh {
            response: live::handle_refresh_external_quotas(
                profile,
                raw,
                source_key.as_deref(),
                force,
                now,
            )?,
            readings: Vec::new(),
        }),
        _ => Err("invalid_request"),
    }
}

pub(super) fn service(profile: &Path, raw: &Value, data: &Value) -> Result<Value, &'static str> {
    service_with(profile, raw, data, now_ms()?, &local_offset)
}

pub(super) fn service_with<F>(
    profile: &Path,
    raw: &Value,
    data: &Value,
    now: i64,
    offset_at: &F,
) -> Result<Value, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    service_with_env(profile, raw, data, now, offset_at, None)
}

pub(super) fn service_with_env<F>(
    profile: &Path,
    raw: &Value,
    data: &Value,
    now: i64,
    offset_at: &F,
    scan_env: Option<&ScanEnv>,
) -> Result<Value, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    match parse_request(data)? {
        ParsedServiceRequest::SaveQuotaPrefs(prefs) => {
            write_quota_prefs(profile, &prefs)?;
            Ok(json!({
                "action": "saveQuotaPrefs",
                "quotaPrefs": prefs,
            }))
        }
        request @ (ParsedServiceRequest::RefreshLimits { .. }
        | ParsedServiceRequest::RefreshExternalQuotas { .. }) => {
            Ok(refresh_request(profile, raw, request, now)?.response)
        }
        ParsedServiceRequest::CachedLimits(action) => {
            let parsed = parse_settings(raw)?;
            let meta = ProfileMeta::load(profile, &parsed)?;
            let (limits, external_quotas) = live::cached_reconciled_quotas(profile, &meta);
            Ok(json!({
                "action": action,
                "limits": limits,
                "agentNames": meta.agent_names(),
                "quotaPrefs": read_quota_prefs(profile),
                "externalQuotas": external_quotas,
            }))
        }
        ParsedServiceRequest::Status => {
            let parsed = parse_settings(raw)?;
            let stats = match locate_usage_db(profile)? {
                None => UsageStatsSummary::default(),
                Some(db_path) => {
                    let conn = open_readonly_db(&db_path)?;
                    query_stats(&conn)?
                }
            };
            let status = build_status(&parsed, &stats, None);
            Ok(json!({
                "action": "status",
                "status": status,
            }))
        }
        ParsedServiceRequest::Load(req) => {
            let today = day_of_with(now, offset_at)?;
            let custom_range = if req.range == RangeKind::Custom {
                let raw_from = req.raw_from.ok_or("invalid_request")?;
                let raw_to = req.raw_to.ok_or("invalid_request")?;
                let from_day = day_of_with(raw_from, offset_at)?;
                let to_day = day_of_with(raw_to, offset_at)?;
                let tomorrow = add_days_with(today, 1, offset_at)?;
                if from_day > to_day || to_day > tomorrow {
                    return Err("invalid_request");
                }
                let next_after_to = add_days_with(to_day, 1, offset_at)?;
                let day_count = ((next_after_to - from_day) as f64 / DAY_MS as f64).round() as i64;
                if day_count < 1 || day_count > MAX_USAGE_DAYS as i64 {
                    return Err("invalid_request");
                }
                Some(DayRange {
                    from: from_day,
                    to: to_day,
                })
            } else {
                None
            };
            let sync_report = if req.is_sync {
                let parsed = parse_settings(raw)?;
                let owned_env;
                let env_ref = match scan_env {
                    Some(e) => e,
                    None => {
                        owned_env = ScanEnv::from_process();
                        &owned_env
                    }
                };
                Some(sync_local_logs_with(profile, &parsed, env_ref, now)?)
            } else {
                None
            };
            load_snapshot(
                profile,
                raw,
                &req,
                now,
                today,
                custom_range,
                sync_report.as_ref(),
                offset_at,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Source resolution & status projection (parity with `attribution.rs` & `manager.ts`)
// ---------------------------------------------------------------------------

fn build_status(
    parsed: &ParsedSettings,
    stats: &UsageStatsSummary,
    sync_report: Option<&LocalSyncReport>,
) -> WireUsageStatus {
    let mut found_agents = Vec::new();
    let mut seen = HashSet::new();
    let mut log_earliest: Option<i64> = None;
    let synced_found: HashSet<&str> = sync_report
        .map(|r| r.found_agents.iter().map(String::as_str).collect())
        .unwrap_or_default();

    for slot in &parsed.readers {
        if !is_real_agent(&slot.agent_id) || slot.shared_with.is_some() {
            continue;
        }
        let stat = stats.logs.get(&slot.agent_id);
        let has_rows = stat.is_some_and(|s| s.rows > 0);
        let found_in_sync = synced_found.contains(slot.agent_id.as_str());
        if has_rows || found_in_sync {
            if seen.insert(slot.agent_id.as_str()) {
                found_agents.push(slot.agent_id.clone());
            }
            if let Some(s) = stat
                && s.rows > 0
            {
                log_earliest = Some(match log_earliest {
                    Some(prev) => prev.min(s.first),
                    None => s.first,
                });
            }
        }
    }

    WireUsageStatus {
        from_computer: parsed.from_computer,
        scanning: None,
        record_since: stats.record_since,
        unavailable: false,
        latest_synced_at: sync_report.and_then(|r| r.latest_synced_at),
        found_agents,
        log_earliest,
        has_log_error: sync_report.is_some_and(|r| r.has_log_error),
    }
}

fn resolve_sources(
    scope: UsageScope,
    parsed: &ParsedSettings,
    stats: &UsageStatsSummary,
) -> BTreeMap<String, &'static str> {
    let mut shared_with: HashMap<&str, &str> = HashMap::new();
    let mut reader_agents: HashSet<&str> = HashSet::new();
    for slot in &parsed.readers {
        reader_agents.insert(slot.agent_id.as_str());
        if let Some(owner) = slot.shared_with.as_deref() {
            shared_with.insert(slot.agent_id.as_str(), owner);
        }
    }
    let base_readers: HashSet<&str> = LOG_READERS.iter().map(|&(id, _)| id).collect();
    let dynamic_base_readers: HashSet<&str> = LOG_READERS
        .iter()
        .filter(|&&(_, has_for_agent)| has_for_agent)
        .map(|&(id, _)| id)
        .collect();
    let log_stat_agents: HashSet<&str> = stats
        .logs
        .iter()
        .filter(|(_, s)| s.rows > 0)
        .map(|(id, _)| id.as_str())
        .collect();
    let log_stat_harnesses: HashSet<&str> =
        log_stat_agents.iter().map(|id| harness_of(id)).collect();

    let has_log_rows = |agent_id: &str| -> bool {
        let harness = harness_of(agent_id);
        let has_reader = reader_agents.contains(agent_id) || base_readers.contains(harness);
        let shared = has_reader && !dynamic_base_readers.contains(harness);
        log_stat_agents.contains(agent_id) || (shared && log_stat_harnesses.contains(harness))
    };

    #[allow(clippy::too_many_arguments)]
    fn counts_logs_inner<'a>(
        agent_id: &'a str,
        parsed: &ParsedSettings,
        shared_with: &HashMap<&'a str, &'a str>,
        reader_agents: &HashSet<&'a str>,
        base_readers: &HashSet<&'a str>,
        dynamic_base_readers: &HashSet<&'a str>,
        has_log_rows: &dyn Fn(&str) -> bool,
        visited: &mut HashSet<&'a str>,
    ) -> bool {
        if !parsed.from_computer || parsed.disabled_log_agents.contains(agent_id) {
            return false;
        }
        if let Some(&owner) = shared_with.get(agent_id) {
            if !visited.insert(agent_id) {
                return false;
            }
            return counts_logs_inner(
                owner,
                parsed,
                shared_with,
                reader_agents,
                base_readers,
                dynamic_base_readers,
                has_log_rows,
                visited,
            );
        }
        if reader_agents.contains(agent_id) {
            return has_log_rows(agent_id);
        }
        let base = harness_of(agent_id);
        if base == agent_id
            || parsed.disabled_log_agents.contains(base)
            || !base_readers.contains(base)
        {
            return false;
        }
        if dynamic_base_readers.contains(base) {
            return has_log_rows(agent_id);
        }
        reader_agents.contains(base) && has_log_rows(agent_id)
    }

    let mut agent_ids: Vec<&str> = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for id in stats.kettu.keys().chain(stats.logs.keys()) {
        if is_real_agent(id) && seen.insert(id.as_str()) {
            agent_ids.push(id.as_str());
        }
    }
    for slot in &parsed.readers {
        if is_real_agent(&slot.agent_id)
            && slot.shared_with.is_none()
            && seen.insert(slot.agent_id.as_str())
        {
            agent_ids.push(slot.agent_id.as_str());
        }
    }

    let is_computer = scope == UsageScope::Computer;
    let mut out = BTreeMap::new();
    for agent_id in agent_ids {
        let mut visited = HashSet::new();
        let use_log = is_computer
            && counts_logs_inner(
                agent_id,
                parsed,
                &shared_with,
                &reader_agents,
                &base_readers,
                &dynamic_base_readers,
                &has_log_rows,
                &mut visited,
            );
        out.insert(agent_id.to_owned(), if use_log { "log" } else { "kettu" });
    }
    out
}

fn first_for_sources(
    stats: &UsageStatsSummary,
    sources: &BTreeMap<String, &'static str>,
) -> Option<i64> {
    let mut min_first: Option<i64> = None;
    for (agent_id, stat) in &stats.kettu {
        if sources.get(agent_id).copied() == Some("kettu") {
            min_first = Some(min_first.map_or(stat.first, |m| m.min(stat.first)));
        }
    }
    for (agent_id, stat) in &stats.logs {
        if sources.get(agent_id).copied() == Some("log") {
            min_first = Some(min_first.map_or(stat.first, |m| m.min(stat.first)));
        }
    }
    min_first
}

fn agents_with_usage(
    stats: &UsageStatsSummary,
    sources_computer: &BTreeMap<String, &'static str>,
    sources_kettu: &BTreeMap<String, &'static str>,
    agent_order: &[String],
) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut out: Vec<String> = Vec::new();
    for id in stats.kettu.keys() {
        if is_real_agent(id)
            && (sources_computer.get(id).copied() == Some("kettu")
                || sources_kettu.get(id).copied() == Some("kettu"))
            && seen.insert(id.as_str())
        {
            out.push(id.clone());
        }
    }
    for id in stats.logs.keys() {
        if is_real_agent(id)
            && (sources_computer.get(id).copied() == Some("log")
                || sources_kettu.get(id).copied() == Some("log"))
            && seen.insert(id.as_str())
        {
            out.push(id.clone());
        }
    }
    sort_agent_ids(&mut out, agent_order);
    out
}

// ---------------------------------------------------------------------------
// Single-pass streaming SQLite aggregation with integer-interned hot-path keys
// ---------------------------------------------------------------------------

struct BucketMetrics {
    input: u64,
    output: u64,
    reasoning: u64,
    cache_read: u64,
    cache_write: u64,
    requests: u64,
    unknown_requests: u64,
    turns: u64,
    model_turns: u64,
    cost: Option<f64>,
    unpriced_tokens: u64,
    cache_saved: f64,
}

#[derive(Clone, Copy)]
struct CachedModelEntry {
    canon_id: u32,
    price: Option<&'static PriceEntry>,
    matches_filter: bool,
}

#[derive(Clone, Copy)]
struct CachedProjectEntry {
    group_id: u32,
    matches_filter: bool,
}

struct ProjectGroupInfo {
    wire_project: Option<String>,
    wire_name: Option<String>,
    scratch: bool,
}

#[derive(Default)]
struct Interners {
    agent_ids: Vec<String>,
    agent_map: HashMap<String, u32>,
    canon_wire_names: Vec<String>,
    canon_map: HashMap<String, u32>,
    model_cache: HashMap<String, CachedModelEntry>,
    proj_groups: Vec<ProjectGroupInfo>,
    proj_group_map: HashMap<(Option<String>, bool), u32>,
    proj_cache: HashMap<String, CachedProjectEntry>,
}

impl Interners {
    fn intern_agent(&mut self, agent_id: &str) -> u32 {
        if let Some(&id) = self.agent_map.get(agent_id) {
            return id;
        }
        let id = self.agent_ids.len() as u32;
        let owned = agent_id.to_owned();
        self.agent_ids.push(owned.clone());
        self.agent_map.insert(owned, id);
        id
    }

    fn resolve_model(
        &mut self,
        model_raw: &str,
        filter_raw: Option<&str>,
        filter_canon: Option<&str>,
    ) -> Result<CachedModelEntry, &'static str> {
        if let Some(&entry) = self.model_cache.get(model_raw) {
            return Ok(entry);
        }
        let canonical = canonical_model(model_raw);
        let canon_id = if let Some(&id) = self.canon_map.get(&canonical) {
            id
        } else {
            let id = self.canon_wire_names.len() as u32;
            self.canon_wire_names.push(safe_model_name(&canonical));
            self.canon_map.insert(canonical.clone(), id);
            id
        };
        let price = price_for(model_raw)?;
        let matches_filter = match (filter_raw, filter_canon) {
            (None, _) => true,
            (Some(raw_f), Some(canon_f)) => model_raw == raw_f || canonical == canon_f,
            _ => false,
        };
        let entry = CachedModelEntry {
            canon_id,
            price,
            matches_filter,
        };
        self.model_cache.insert(model_raw.to_owned(), entry);
        Ok(entry)
    }

    fn resolve_project(
        &mut self,
        raw: &str,
        meta: &ProfileMeta,
        project_filter: Option<&str>,
    ) -> CachedProjectEntry {
        if let Some(&entry) = self.proj_cache.get(raw) {
            return entry;
        }
        let (wire_project, wire_name, scratch, matches_filter) =
            classify_project_raw(raw, meta, project_filter);
        let group_key = (wire_project.clone(), scratch);
        let group_id = if let Some(&id) = self.proj_group_map.get(&group_key) {
            id
        } else {
            let id = self.proj_groups.len() as u32;
            self.proj_groups.push(ProjectGroupInfo {
                wire_project,
                wire_name,
                scratch,
            });
            self.proj_group_map.insert(group_key, id);
            id
        };
        let entry = CachedProjectEntry {
            group_id,
            matches_filter,
        };
        self.proj_cache.insert(raw.to_owned(), entry);
        entry
    }
}

fn folder_basename(project_path: &str) -> String {
    let trimmed = project_path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return project_path.to_owned();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(sep) => {
            let tail = &trimmed[sep + 1..];
            if tail.is_empty() {
                trimmed.to_owned()
            } else {
                tail.to_owned()
            }
        }
        None => trimmed.to_owned(),
    }
}

fn safe_model_name(model: &str) -> String {
    if model.encode_utf16().count() > MAX_MODEL_CHARS || has_forbidden_chars(model) {
        String::new()
    } else {
        model.to_owned()
    }
}

fn classify_project_raw(
    raw: &str,
    meta: &ProfileMeta,
    project_filter: Option<&str>,
) -> (Option<String>, Option<String>, bool, bool) {
    if raw.is_empty() {
        return (None, None, false, project_filter.is_none_or(str::is_empty));
    }
    if raw.starts_with("plugin:") {
        let valid_wire =
            raw.encode_utf16().count() <= MAX_PROJECT_CHARS && !has_forbidden_chars(raw);
        let matches_filter = match project_filter {
            None => true,
            Some("") => false,
            Some(f) => f == raw,
        };
        return (
            valid_wire.then(|| raw.to_owned()),
            valid_wire.then(|| folder_basename(raw)),
            false,
            matches_filter,
        );
    }
    if meta.is_scratch(raw) {
        return (None, None, true, project_filter.is_none_or(str::is_empty));
    }
    let mapped = meta.worktree_project(raw).unwrap_or(raw);
    let valid_wire =
        mapped.encode_utf16().count() <= MAX_PROJECT_CHARS && !has_forbidden_chars(mapped);
    let matches_filter = match project_filter {
        None => true,
        Some("") => false,
        Some(f) => mapped == f,
    };
    (
        valid_wire.then(|| mapped.to_owned()),
        valid_wire.then(|| folder_basename(mapped)),
        false,
        matches_filter,
    )
}

fn validate_project_filter(
    raw_project: &str,
    meta: &ProfileMeta,
    conn: Option<&Connection>,
) -> Result<String, &'static str> {
    if raw_project.is_empty() {
        return Ok(String::new());
    }
    if let Some(conn) = conn {
        let mut stmt = conn
            .prepare("SELECT DISTINCT project FROM buckets WHERE project != ''")
            .map_err(|_| "request_failed")?;
        let mut rows = stmt.query([]).map_err(|_| "request_failed")?;
        while let Some(row) = rows.next().map_err(|_| "request_failed")? {
            let stored = read_strict_text(row, 0)?;
            if !stored.starts_with("plugin:") && meta.is_scratch(stored) {
                continue;
            }
            let mapped = if stored.starts_with("plugin:") {
                stored
            } else {
                meta.worktree_project(stored).unwrap_or(stored)
            };
            if mapped == raw_project {
                return Ok(raw_project.to_owned());
            }
        }
    }
    if let Some(registered) = meta.resolve_registered_project(raw_project) {
        return Ok(registered.to_owned());
    }
    Err("project_unavailable")
}

/// Finds the bucket index `i` such that `bounds[i] <= q < bounds[i + 1]`.
/// Uses O(1) cursor advancement for monotonically ascending `q` with binary-search fallback.
fn bucket_index(bounds: &[i64], cursor: &mut usize, q: i64) -> Option<usize> {
    if bounds.len() < 2 || q < bounds[0] || q >= *bounds.last().unwrap() {
        return None;
    }
    let last_bucket = bounds.len() - 2;
    let mut i = (*cursor).min(last_bucket);
    if q < bounds[i] {
        let pos = bounds.partition_point(|&b| b <= q);
        i = pos.saturating_sub(1).min(last_bucket);
    } else {
        while i < last_bucket && q >= bounds[i + 1] {
            i += 1;
        }
    }
    *cursor = i;
    Some(i)
}

#[derive(Default)]
struct DayAcc {
    entries: Vec<(usize, u32, WireTokenParts)>,
    index: HashMap<(usize, u32), usize>,
}

impl DayAcc {
    fn add(
        &mut self,
        day: usize,
        agent_idx: u32,
        metrics: &BucketMetrics,
        use_model_turns: bool,
    ) -> Result<(), &'static str> {
        let key = (day, agent_idx);
        if let Some(&idx) = self.index.get(&key) {
            self.entries[idx].2.add_bucket(metrics, use_model_turns)
        } else {
            let mut parts = WireTokenParts::default();
            parts.add_bucket(metrics, use_model_turns)?;
            let idx = self.entries.len();
            self.index.insert(key, idx);
            self.entries.push((day, agent_idx, parts));
            Ok(())
        }
    }

    fn finish(mut self, interners: &Interners) -> Result<Vec<WireDayUsage>, &'static str> {
        self.entries.truncate(MAX_ARRAY_ITEMS);
        let mut out = Vec::with_capacity(self.entries.len());
        for (day, agent_idx, mut parts) in self.entries {
            parts.finalize()?;
            out.push(WireDayUsage {
                day,
                agent_id: interners.agent_ids[agent_idx as usize].clone(),
                parts,
            });
        }
        Ok(out)
    }
}

#[derive(Default)]
struct HourAcc {
    entries: Vec<(u32, u32, WireTokenParts)>,
    index: HashMap<(u32, u32), usize>,
}

impl HourAcc {
    fn add(
        &mut self,
        hour: u32,
        agent_idx: u32,
        metrics: &BucketMetrics,
        use_model_turns: bool,
    ) -> Result<(), &'static str> {
        let key = (hour, agent_idx);
        if let Some(&idx) = self.index.get(&key) {
            self.entries[idx].2.add_bucket(metrics, use_model_turns)
        } else {
            let mut parts = WireTokenParts::default();
            parts.add_bucket(metrics, use_model_turns)?;
            let idx = self.entries.len();
            self.index.insert(key, idx);
            self.entries.push((hour, agent_idx, parts));
            Ok(())
        }
    }

    fn finish(mut self, interners: &Interners) -> Result<Vec<WireHourUsage>, &'static str> {
        self.entries.truncate(MAX_ARRAY_ITEMS);
        let mut out = Vec::with_capacity(self.entries.len());
        for (hour, agent_idx, mut parts) in self.entries {
            parts.finalize()?;
            out.push(WireHourUsage {
                hour,
                agent_id: interners.agent_ids[agent_idx as usize].clone(),
                parts,
            });
        }
        Ok(out)
    }
}

#[derive(Default)]
struct ModelAcc {
    entries: Vec<(u32, u32, WireTokenParts)>,
    index: HashMap<(u32, u32), usize>,
}

impl ModelAcc {
    fn add(
        &mut self,
        agent_idx: u32,
        canon_id: u32,
        metrics: &BucketMetrics,
    ) -> Result<(), &'static str> {
        let key = (agent_idx, canon_id);
        if let Some(&idx) = self.index.get(&key) {
            // Model rows ALWAYS use `model_turns` (parity with `db.rs` `Parts::from_row(..., true)`).
            self.entries[idx].2.add_bucket(metrics, true)
        } else {
            let mut parts = WireTokenParts::default();
            parts.add_bucket(metrics, true)?;
            let idx = self.entries.len();
            self.index.insert(key, idx);
            self.entries.push((agent_idx, canon_id, parts));
            Ok(())
        }
    }

    fn finish(mut self, interners: &Interners) -> Result<Vec<WireModelUsage>, &'static str> {
        self.entries.truncate(MAX_ARRAY_ITEMS);
        let mut out = Vec::with_capacity(self.entries.len());
        for (agent_idx, canon_id, mut parts) in self.entries {
            parts.finalize()?;
            out.push(WireModelUsage {
                agent_id: interners.agent_ids[agent_idx as usize].clone(),
                model: interners.canon_wire_names[canon_id as usize].clone(),
                parts,
            });
        }
        Ok(out)
    }
}

#[derive(Default)]
struct ProjectAcc {
    entries: Vec<(u32, u32, WireTokenParts)>,
    index: HashMap<(u32, u32), usize>,
}

impl ProjectAcc {
    fn add(
        &mut self,
        agent_idx: u32,
        group_id: u32,
        metrics: &BucketMetrics,
        use_model_turns: bool,
    ) -> Result<(), &'static str> {
        let key = (agent_idx, group_id);
        if let Some(&idx) = self.index.get(&key) {
            self.entries[idx].2.add_bucket(metrics, use_model_turns)
        } else {
            let mut parts = WireTokenParts::default();
            parts.add_bucket(metrics, use_model_turns)?;
            let idx = self.entries.len();
            self.index.insert(key, idx);
            self.entries.push((agent_idx, group_id, parts));
            Ok(())
        }
    }

    fn finish(mut self, interners: &Interners) -> Result<Vec<WireProjectUsage>, &'static str> {
        self.entries.truncate(MAX_ARRAY_ITEMS);
        let mut out = Vec::with_capacity(self.entries.len());
        for (agent_idx, group_id, mut parts) in self.entries {
            parts.finalize()?;
            let info = &interners.proj_groups[group_id as usize];
            out.push(WireProjectUsage {
                agent_id: interners.agent_ids[agent_idx as usize].clone(),
                project: info.wire_project.clone(),
                name: info.wire_name.clone(),
                scratch: info.scratch,
                parts,
            });
        }
        Ok(out)
    }
}

struct ClockZoneQuarters {
    from_q: i64,
    to_q: i64,
    offset_quarters: i64,
}

fn build_clock_zone_quarters(clock_range: DayRange, zones: &[ClockZone]) -> Vec<ClockZoneQuarters> {
    let clk_from = clock_range.from.div_euclid(QUARTER_MS);
    let clk_end = clock_range.to.div_euclid(QUARTER_MS);
    let mut out = Vec::with_capacity(zones.len());
    for (i, zone) in zones.iter().enumerate() {
        let a = clk_from.max(zone.from.div_euclid(QUARTER_MS));
        let b = match zones.get(i + 1) {
            Some(next) => clk_end.min(next.from.div_euclid(QUARTER_MS)),
            None => clk_end,
        };
        if a < b {
            out.push(ClockZoneQuarters {
                from_q: a,
                to_q: b,
                offset_quarters: zone.offset_minutes / 15,
            });
        }
    }
    out
}

fn clock_hour_for_quarter(
    zones: &[ClockZoneQuarters],
    cursor: &mut usize,
    quarter: i64,
) -> Option<u32> {
    if zones.is_empty() {
        return None;
    }
    let mut idx = (*cursor).min(zones.len() - 1);
    if quarter < zones[idx].from_q {
        idx = zones
            .partition_point(|z| z.from_q <= quarter)
            .saturating_sub(1);
    } else {
        while idx + 1 < zones.len() && quarter >= zones[idx].to_q {
            idx += 1;
        }
    }
    *cursor = idx;
    let z = &zones[idx];
    if quarter >= z.from_q && quarter < z.to_q {
        Some(((quarter + z.offset_quarters).rem_euclid(96) / 4) as u32)
    } else {
        None
    }
}

#[allow(clippy::too_many_arguments)]
fn load_snapshot<F>(
    profile: &Path,
    raw: &Value,
    req: &ParsedLoadRequest,
    now: i64,
    today: i64,
    custom_range: Option<DayRange>,
    sync_report: Option<&LocalSyncReport>,
    offset_at: &F,
) -> Result<Value, &'static str>
where
    F: Fn(OffsetDateTime) -> Result<UtcOffset, &'static str>,
{
    let parsed = parse_settings(raw)?;
    let meta = ProfileMeta::load(profile, &parsed)?;
    let quota_prefs = read_quota_prefs(profile);

    let conn = match locate_usage_db(profile)? {
        None => None,
        Some(db_path) => Some(open_readonly_db(&db_path)?),
    };
    let stats = match conn.as_ref() {
        None => UsageStatsSummary::default(),
        Some(c) => query_stats(c)?,
    };

    // Validate project filter against DB-logged projects and registered projects.
    let project_filter = match req.project.as_deref() {
        None => None,
        Some(p) => Some(validate_project_filter(p, &meta, conn.as_ref())?),
    };

    let status = build_status(&parsed, &stats, sync_report);
    let sources_computer = resolve_sources(UsageScope::Computer, &parsed, &stats);
    let sources_kettu = resolve_sources(UsageScope::Kettu, &parsed, &stats);
    let sources_main = match req.scope {
        UsageScope::Computer => &sources_computer,
        UsageScope::Kettu => &sources_kettu,
    };
    let first = first_for_sources(&stats, sources_main);
    let agents = agents_with_usage(
        &stats,
        &sources_computer,
        &sources_kettu,
        &parsed.agent_order,
    );
    let prices_as_of_str = prices_as_of()?.to_owned();

    // Because `first` is already known from `stats`, `range = "all"` resolves in ONE pass!
    let heat = heatmap_range_with(today, req.first_day, offset_at)?;
    let range = range_of_with(req.range, today, first, custom_range, offset_at)?;
    let cmp = comparison_with(req.range, range, today, now, offset_at)?;
    let earliest_allowed = add_days_with(today, -(MAX_USAGE_DAYS as i64 - 1), offset_at)?;
    let span_from = earliest_allowed.max(range.from.min(heat.from).min(
        if cmp.kind == CompareKind::Before {
            cmp.from
        } else {
            range.from
        },
    ));
    let span_to = range.to.max(heat.to);
    let starts = day_starts_with(
        DayRange {
            from: span_from,
            to: span_to,
        },
        offset_at,
    )?;
    let hourly = if req.range == RangeKind::Day1
        || (req.range == RangeKind::Custom && is_one_local_day_with(range, offset_at)?)
    {
        Some(hour_starts_with(range, offset_at)?)
    } else {
        None
    };
    let clock_range = if hourly.is_some() {
        DayRange {
            from: add_days_with(range.to, -CLOCK_DAYS, offset_at)?,
            to: range.to,
        }
    } else {
        range
    };
    let clock_zones = clock_zones_with(clock_range.from, clock_range.to, offset_at)?;
    let clock_zone_q = build_clock_zone_quarters(clock_range, &clock_zones);
    let same_time_span = (cmp.kind == CompareKind::SameTime).then_some(DayRange {
        from: cmp.from,
        to: cmp.to,
    });
    let filtered =
        req.scope != UsageScope::Computer || req.model.is_some() || project_filter.is_some();
    let recent_starts_slice = &starts[starts.len().saturating_sub(31)..];

    // Precompute quarter boundaries for all accumulators.
    let starts_q: Vec<i64> = starts.iter().map(|&t| t.div_euclid(QUARTER_MS)).collect();
    let hourly_q: Option<Vec<i64>> = hourly
        .as_ref()
        .map(|hs| hs.iter().map(|&t| t.div_euclid(QUARTER_MS)).collect());
    let recent_q: Vec<i64> = if filtered {
        recent_starts_slice
            .iter()
            .map(|&t| t.div_euclid(QUARTER_MS))
            .collect()
    } else {
        Vec::new()
    };
    let range_from_q = range.from.div_euclid(QUARTER_MS);
    let range_to_q = range.to.div_euclid(QUARTER_MS);
    let same_time_q =
        same_time_span.map(|s| (s.from.div_euclid(QUARTER_MS), s.to.div_euclid(QUARTER_MS)));

    // Overall single-pass scan window covering every requested sub-range.
    let mut scan_from_q = *starts_q.first().unwrap_or(&range_from_q);
    let mut scan_to_q = *starts_q.last().unwrap_or(&range_to_q);
    scan_from_q = scan_from_q.min(range_from_q);
    scan_to_q = scan_to_q.max(range_to_q);
    if let Some(first_cz) = clock_zone_q.first() {
        scan_from_q = scan_from_q.min(first_cz.from_q);
    }
    if let Some(last_cz) = clock_zone_q.last() {
        scan_to_q = scan_to_q.max(last_cz.to_q);
    }
    if let Some((st_from, st_to)) = same_time_q {
        scan_from_q = scan_from_q.min(st_from);
        scan_to_q = scan_to_q.max(st_to);
    }

    let mut interners = Interners::default();
    let mut main_days = DayAcc::default();
    let mut main_clock = HourAcc::default();
    let mut main_models = ModelAcc::default();
    let mut main_projects = ProjectAcc::default();
    let mut hour_days = DayAcc::default();
    let mut same_time_days = DayAcc::default();
    let mut same_time_models = ModelAcc::default();
    let mut same_time_projects = ProjectAcc::default();
    let mut recent_days = DayAcc::default();

    let use_model_turns = req.model.is_some();
    let canonical_filter_model = req.model.as_deref().map(canonical_model);

    if let Some(c) = conn.as_ref()
        && scan_to_q > scan_from_q
    {
        let mut stmt = c
            .prepare(
                "SELECT quarter, source, agent_id, model, project, reported, \
                        rows, input, output, reasoning, cache_read, cache_write, cache_write_1h, \
                        turns, cost, model_turns, unknown_requests \
                 FROM buckets \
                 WHERE quarter >= ?1 AND quarter < ?2 \
                 ORDER BY quarter",
            )
            .map_err(|_| "request_failed")?;
        let mut rows = stmt
            .query(params![scan_from_q, scan_to_q])
            .map_err(|_| "request_failed")?;

        let mut day_cursor = 0usize;
        let mut hour_cursor = 0usize;
        let mut recent_cursor = 0usize;
        let mut clock_cursor = 0usize;

        while let Some(row) = rows.next().map_err(|_| "request_failed")? {
            let quarter = read_strict_i64(row, 0)?;
            let source = read_strict_text(row, 1)?;
            let agent_id = read_strict_text(row, 2)?;
            if !is_real_agent(agent_id) {
                continue;
            }
            let counts_main = sources_main.get(agent_id).copied() == Some(source);
            let counts_recent = filtered
                && sources_computer.get(agent_id).copied() == Some(source)
                && !recent_q.is_empty()
                && quarter >= recent_q[0]
                && quarter < *recent_q.last().unwrap();
            if !counts_main && !counts_recent {
                continue;
            }

            let model_raw = read_strict_text(row, 3)?;
            let project_raw = read_strict_text(row, 4)?;
            let reported = read_strict_i64(row, 5)?;
            if reported != 0 && reported != 1 {
                return Err("request_failed");
            }
            let row_count = read_strict_non_neg_u64(row, 6)?;
            let input = read_strict_non_neg_u64(row, 7)?;
            let output = read_strict_non_neg_u64(row, 8)?;
            let reasoning = read_strict_non_neg_u64(row, 9)?;
            let cache_read = read_strict_non_neg_u64(row, 10)?;
            let cache_write = read_strict_non_neg_u64(row, 11)?;
            let cache_write_1h = read_strict_non_neg_u64(row, 12)?;
            if cache_write_1h > cache_write {
                return Err("request_failed");
            }
            let turns = read_strict_non_neg_u64(row, 13)?;
            let row_cost = read_strict_non_neg_f64(row, 14)?;
            let model_turns = read_strict_non_neg_u64(row, 15)?;
            let unknown_requests = read_strict_non_neg_u64(row, 16)?;

            let agent_idx = interners.intern_agent(agent_id);
            let model_entry = interners.resolve_model(
                model_raw,
                req.model.as_deref(),
                canonical_filter_model.as_deref(),
            )?;

            // Compute row pricing metrics (exact parity with `SUMS_SQL` in `db.rs`).
            let total_tokens = input
                .checked_add(output)
                .and_then(|v| v.checked_add(reasoning))
                .and_then(|v| v.checked_add(cache_read))
                .and_then(|v| v.checked_add(cache_write))
                .ok_or("request_failed")?;

            let cost = if reported == 1 {
                Some(row_cost)
            } else if let Some(entry) = model_entry.price
                && row_count > 0
            {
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
                Some(est)
            } else {
                None
            };
            let unpriced_tokens = if reported == 1 || model_entry.price.is_some() {
                0
            } else {
                total_tokens
            };
            let cache_saved = match model_entry.price {
                Some(entry) => (cache_read as f64) * (entry.input - entry.cache_read),
                None => 0.0,
            };

            let metrics = BucketMetrics {
                input,
                output,
                reasoning,
                cache_read,
                cache_write,
                requests: row_count,
                unknown_requests,
                turns,
                model_turns,
                cost,
                unpriced_tokens,
                cache_saved,
            };

            // Unfiltered recentDays for overview strip (always scope = computer, turns).
            if counts_recent
                && let Some(r_idx) = bucket_index(&recent_q, &mut recent_cursor, quarter)
            {
                recent_days.add(r_idx, agent_idx, &metrics, false)?;
            }

            if !counts_main || !model_entry.matches_filter {
                continue;
            }

            let proj_entry =
                interners.resolve_project(project_raw, &meta, project_filter.as_deref());
            if !proj_entry.matches_filter {
                continue;
            }

            // 1. Main daily/heatmap buckets
            if let Some(d_idx) = bucket_index(&starts_q, &mut day_cursor, quarter) {
                main_days.add(d_idx, agent_idx, &metrics, use_model_turns)?;
            }

            // 2. Main range models & projects + hourly buckets
            if quarter >= range_from_q && quarter < range_to_q {
                main_models.add(agent_idx, model_entry.canon_id, &metrics)?;
                main_projects.add(agent_idx, proj_entry.group_id, &metrics, use_model_turns)?;
                if let Some(ref hq) = hourly_q
                    && let Some(h_idx) = bucket_index(hq, &mut hour_cursor, quarter)
                {
                    hour_days.add(h_idx, agent_idx, &metrics, use_model_turns)?;
                }
            }

            // 3. Main clock hour-of-day buckets
            if let Some(hour) = clock_hour_for_quarter(&clock_zone_q, &mut clock_cursor, quarter) {
                main_clock.add(hour, agent_idx, &metrics, use_model_turns)?;
            }

            // 4. Yesterday same-time comparison summary (when range == "1")
            if let Some((st_from, st_to)) = same_time_q
                && quarter >= st_from
                && quarter < st_to
            {
                same_time_days.add(0, agent_idx, &metrics, use_model_turns)?;
                same_time_models.add(agent_idx, model_entry.canon_id, &metrics)?;
                same_time_projects.add(
                    agent_idx,
                    proj_entry.group_id,
                    &metrics,
                    use_model_turns,
                )?;
            }
        }
    }

    let summary_days = main_days.finish(&interners)?;
    let summary_clock = main_clock.finish(&interners)?;
    let summary_models = main_models.finish(&interners)?;
    let summary_projects = main_projects.finish(&interners)?;

    let hours_summary = if hourly.is_some() {
        Some(WireUsageSummary {
            days: hour_days.finish(&interners)?,
            clock: Vec::new(),
            models: summary_models.clone(),
            projects: summary_projects.clone(),
            sources: sources_main.clone(),
            first,
            agents: agents.clone(),
            prices_as_of: prices_as_of_str.clone(),
        })
    } else {
        None
    };

    let same_time_summary = if same_time_span.is_some() {
        Some(WireUsageSummary {
            days: same_time_days.finish(&interners)?,
            clock: Vec::new(),
            models: same_time_models.finish(&interners)?,
            projects: same_time_projects.finish(&interners)?,
            sources: sources_main.clone(),
            first,
            agents: agents.clone(),
            prices_as_of: prices_as_of_str.clone(),
        })
    } else {
        None
    };

    let summary = WireUsageSummary {
        days: summary_days,
        clock: summary_clock,
        models: summary_models,
        projects: summary_projects,
        sources: sources_main.clone(),
        first,
        agents: agents.clone(),
        prices_as_of: prices_as_of_str,
    };

    let recent_days_out = if filtered {
        Some(recent_days.finish(&interners)?)
    } else {
        None
    };

    let (limits, external_quotas) = live::cached_reconciled_quotas(profile, &meta);
    let unreported_agents = meta.unreported_agents(&agents);
    let snapshot = WireUsageSnapshot {
        action: if req.is_sync { "sync" } else { "load" },
        generated_at: now,
        today,
        range: req.range.as_wire(),
        scope: req.scope.as_wire(),
        range_from: range.from,
        range_to: range.to,
        clock_from: clock_range.from,
        clock_to: clock_range.to,
        compare_kind: cmp.kind.as_wire(),
        compare_from: cmp.from,
        compare_to: cmp.to,
        starts,
        hour_starts: hourly,
        summary,
        recent_days: recent_days_out,
        hours_summary,
        same_time_summary,
        status,
        limits,
        external_quotas,
        quota_prefs,
        unreported_agents,
        agent_names: meta.agent_names().clone(),
    };

    serde_json::to_value(snapshot).map_err(|_| "request_failed")
}
