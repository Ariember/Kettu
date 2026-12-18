//! Live usage state, host service responses and pure analytics for GPUI `--live`.
use std::collections::BTreeMap;

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset};

use crate::{Page, Workbench, ui::Theme};

const DAY_MS: i64 = 86_400_000;
const DAILY_BARS_LIMIT: usize = 92;
const WEEKLY_DAYS_LIMIT: usize = 731;
const BREAKDOWN_FOLD_ROWS: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveRange {
    Today,
    #[default]
    Days7,
    Days30,
    Days90,
    Year,
    All,
}

impl LiveRange {
    pub(crate) const ALL: [Self; 6] = [
        Self::Today,
        Self::Days7,
        Self::Days30,
        Self::Days90,
        Self::Year,
        Self::All,
    ];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Today => "1",
            Self::Days7 => "7",
            Self::Days30 => "30",
            Self::Days90 => "90",
            Self::Year => "365",
            Self::All => "all",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Today => t.tr("Today", "今天"),
            Self::Days7 => t.tr("7d", "7 天"),
            Self::Days30 => t.tr("30d", "30 天"),
            Self::Days90 => t.tr("90d", "90 天"),
            Self::Year => t.tr("1y", "1 年"),
            Self::All => t.tr("All", "全部"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveScope {
    #[default]
    Computer,
    Kettu,
}

impl LiveScope {
    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Computer => "computer",
            Self::Kettu => "kettu",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveMetric {
    #[default]
    Tokens,
    Requests,
    Cost,
}

impl LiveMetric {
    pub(crate) fn is_turns(self, scope: LiveScope) -> bool {
        self == Self::Requests && scope == LiveScope::Kettu
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiveBreakdownDim {
    Model,
    Project,
    Agent,
    TokenType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrendUnit {
    Hour,
    Day,
    Week,
    Month,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UsageQuery {
    pub(crate) range: LiveRange,
    pub(crate) scope: LiveScope,
    pub(crate) model: Option<String>,
    pub(crate) project: Option<String>,
    pub(crate) first_day: u8,
}

impl UsageQuery {
    fn to_payload(&self, sync: bool) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("action".into(), json!(if sync { "sync" } else { "load" }));
        obj.insert("range".into(), json!(self.range.as_wire()));
        obj.insert("scope".into(), json!(self.scope.as_wire()));
        obj.insert("firstDay".into(), json!(self.first_day));
        if let Some(model) = &self.model {
            obj.insert("model".into(), json!(model));
        }
        if let Some(project) = &self.project {
            obj.insert("project".into(), json!(project));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TokenParts {
    #[serde(default)]
    pub(crate) input: f64,
    #[serde(default)]
    pub(crate) output: f64,
    #[serde(default)]
    pub(crate) reasoning: f64,
    #[serde(default)]
    pub(crate) cache_read: f64,
    #[serde(default)]
    pub(crate) cache_write: f64,
    #[serde(default)]
    pub(crate) requests: u64,
    #[serde(default)]
    pub(crate) turns: u64,
    #[serde(default)]
    pub(crate) cost: Option<f64>,
    #[serde(default)]
    pub(crate) unpriced_tokens: f64,
    #[serde(default)]
    pub(crate) cache_saved: f64,
}

impl TokenParts {
    pub(crate) fn total_tokens(&self) -> f64 {
        self.input + self.output + self.reasoning + self.cache_read + self.cache_write
    }

    pub(crate) fn add_assign(&mut self, other: &Self) {
        self.input += other.input;
        self.output += other.output;
        self.reasoning += other.reasoning;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.requests = self.requests.saturating_add(other.requests);
        self.turns = self.turns.saturating_add(other.turns);
        self.unpriced_tokens += other.unpriced_tokens;
        self.cache_saved += other.cache_saved;
        if let Some(c) = other.cost {
            self.cost = Some(self.cost.unwrap_or(0.0) + c);
        }
    }

    pub(crate) fn metric_value(&self, metric: LiveMetric, scope: LiveScope) -> Option<f64> {
        match metric {
            LiveMetric::Tokens => Some(self.total_tokens()),
            LiveMetric::Requests => Some(if scope == LiveScope::Kettu {
                self.turns as f64
            } else {
                self.requests as f64
            }),
            LiveMetric::Cost => self.cost,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DayUsage {
    pub(crate) day: usize,
    pub(crate) agent_id: String,
    #[serde(flatten)]
    pub(crate) parts: TokenParts,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HourUsage {
    pub(crate) hour: usize,
    pub(crate) agent_id: String,
    #[serde(flatten)]
    pub(crate) parts: TokenParts,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ModelUsage {
    pub(crate) agent_id: String,
    pub(crate) model: String,
    #[serde(flatten)]
    pub(crate) parts: TokenParts,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProjectUsage {
    pub(crate) agent_id: String,
    pub(crate) project: Option<String>,
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) scratch: bool,
    #[serde(flatten)]
    pub(crate) parts: TokenParts,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageSummary {
    #[serde(default)]
    pub(crate) days: Vec<DayUsage>,
    #[serde(default)]
    pub(crate) clock: Vec<HourUsage>,
    #[serde(default)]
    pub(crate) models: Vec<ModelUsage>,
    #[serde(default)]
    pub(crate) projects: Vec<ProjectUsage>,
    #[serde(default)]
    pub(crate) sources: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) first: Option<i64>,
    #[serde(default)]
    pub(crate) agents: Vec<String>,
    #[serde(default)]
    pub(crate) prices_as_of: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScanProgress {
    #[serde(default)]
    pub(crate) bytes: u64,
    #[serde(default)]
    pub(crate) done_bytes: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageStatus {
    #[serde(default)]
    pub(crate) from_computer: bool,
    #[serde(default)]
    pub(crate) scanning: Option<ScanProgress>,
    #[serde(default)]
    pub(crate) unavailable: bool,
    #[serde(default)]
    pub(crate) latest_synced_at: Option<i64>,
    #[serde(default)]
    pub(crate) found_agents: Vec<String>,
    #[serde(default)]
    pub(crate) log_earliest: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanLimit {
    #[serde(default)]
    pub(crate) window: String,
    pub(crate) label: String,
    pub(crate) state: String,
    pub(crate) used_percent: Option<f64>,
    pub(crate) resets_at: Option<i64>,
    /// The model pool column, such as Antigravity's "Gemini"; none for a single-ring card.
    #[serde(default)]
    pub(crate) pool: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanCard {
    pub(crate) agent_id: String,
    pub(crate) harness_id: String,
    pub(crate) name: String,
    pub(crate) tier: Option<String>,
    #[serde(default)]
    pub(crate) limits: Vec<PlanLimit>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageSnapshot {
    pub(crate) generated_at: i64,
    pub(crate) today: i64,
    pub(crate) range_from: i64,
    pub(crate) range_to: i64,
    pub(crate) compare_kind: String,
    pub(crate) compare_from: i64,
    pub(crate) compare_to: i64,
    #[serde(default)]
    pub(crate) starts: Vec<i64>,
    #[serde(default)]
    pub(crate) hour_starts: Option<Vec<i64>>,
    pub(crate) summary: UsageSummary,
    #[serde(default)]
    pub(crate) hours_summary: Option<UsageSummary>,
    #[serde(default)]
    pub(crate) same_time_summary: Option<UsageSummary>,
    pub(crate) status: UsageStatus,
    #[serde(default)]
    pub(crate) limits: Vec<PlanCard>,
    #[serde(default)]
    pub(crate) agent_names: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    Changed,
    Status {
        status: UsageStatus,
    },
    Limits {
        #[serde(rename = "agentId")]
        agent_id: String,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        cards: Vec<PlanCard>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct InFlight {
    pub(crate) token: u32,
    pub(crate) id: usize,
    pub(crate) query: UsageQuery,
    pub(crate) sync: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsagePicker {
    Agent,
    Source,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) range: LiveRange,
    pub(crate) scope: LiveScope,
    pub(crate) metric: LiveMetric,
    pub(crate) agent_filter: Option<String>,
    pub(crate) model_filter: Option<String>,
    pub(crate) project_filter: Option<String>,
    pub(crate) selected_day_ms: Option<i64>,
    /// The open header menu and where it was opened.
    pub(crate) picker: Option<(UsagePicker, gpui::Point<gpui::Pixels>)>,
    pub(crate) snapshot: Option<UsageSnapshot>,
    pub(crate) status_override: Option<UsageStatus>,
    pub(crate) error: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) in_flight: Option<InFlight>,
    pub(crate) loaded_query: Option<UsageQuery>,
    pub(crate) failed_query: Option<UsageQuery>,
}

impl State {
    pub(crate) fn current_query(&self) -> UsageQuery {
        UsageQuery {
            range: self.range,
            scope: self.scope,
            model: self.model_filter.clone(),
            project: self.project_filter.clone(),
            first_day: 1,
        }
    }

    pub(crate) fn status(&self) -> Option<&UsageStatus> {
        self.status_override
            .as_ref()
            .or_else(|| self.snapshot.as_ref().map(|s| &s.status))
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.in_flight.is_some()
    }

    pub(crate) fn is_syncing(&self) -> bool {
        self.in_flight.as_ref().is_some_and(|f| f.sync)
    }

    pub(crate) fn is_narrowed(&self) -> bool {
        let from_computer = self.status().is_some_and(|s| s.from_computer);
        (self.scope == LiveScope::Kettu && from_computer)
            || self.model_filter.is_some()
            || self.project_filter.is_some()
    }

    pub(crate) fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> bool {
        if token == 0 {
            let Ok(value) = result else {
                return false;
            };
            return self.apply_push_event(value);
        }

        let Some(pending) = &self.in_flight else {
            return false;
        };
        if pending.token != token || pending.id != id {
            return false;
        }
        let query = pending.query.clone();
        self.in_flight = None;

        match result {
            Ok(value) => match serde_json::from_value::<UsageSnapshot>(value) {
                Ok(snapshot) => {
                    if let Some(agent_id) = &self.agent_filter
                        && !snapshot.summary.agents.iter().any(|a| a == agent_id)
                    {
                        self.agent_filter = None;
                    }
                    self.status_override = Some(snapshot.status.clone());
                    self.snapshot = Some(snapshot);
                    self.loaded_query = Some(query);
                    self.failed_query = None;
                    self.error = None;
                    true
                }
                Err(_) => {
                    self.failed_query = Some(query);
                    self.error = Some("invalid_response".into());
                    true
                }
            },
            Err(code) => {
                self.failed_query = Some(query);
                self.error = Some(code);
                true
            }
        }
    }

    fn apply_push_event(&mut self, value: Value) -> bool {
        let Ok(event) = serde_json::from_value::<PushEvent>(value) else {
            return false;
        };
        match event {
            PushEvent::Changed => {
                self.dirty = true;
                true
            }
            PushEvent::Status { status } => {
                if let Some(snap) = &mut self.snapshot {
                    snap.status = status.clone();
                }
                self.status_override = Some(status);
                true
            }
            PushEvent::Limits {
                agent_id,
                name,
                cards,
            } => {
                if let Some(snap) = &mut self.snapshot {
                    if let Some(display) = name {
                        snap.agent_names.insert(agent_id.clone(), display);
                    }
                    snap.limits.retain(|c| c.agent_id != agent_id);
                    snap.limits.extend(cards);
                    return true;
                }
                false
            }
        }
    }
}

impl Workbench {
    /// Idempotent on-demand load invoked from the Usage page render path.
    /// Never runs write operations (`usage.sync`) automatically.
    pub(crate) fn ensure_live_usage_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let wanted = self.live_usage.current_query();
        let dirty = self.live_usage.dirty;
        if let Some(in_flight) = &self.live_usage.in_flight
            && in_flight.query == wanted
            && !dirty
        {
            return;
        }
        if !dirty
            && (self.live_usage.loaded_query.as_ref() == Some(&wanted)
                || self.live_usage.failed_query.as_ref() == Some(&wanted))
        {
            return;
        }
        self.live_usage.dirty = false;
        self.live_usage.failed_query = None;
        let id = self.active;
        let payload = wanted.to_payload(false);
        if let Some(token) = self.send_service("usage", id, payload, cx) {
            self.live_usage.in_flight = Some(InFlight {
                token,
                id,
                query: wanted,
                sync: false,
            });
        }
    }

    pub(crate) fn request_live_usage(&mut self, sync: bool, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let wanted = self.live_usage.current_query();
        self.live_usage.dirty = false;
        self.live_usage.failed_query = None;
        if !sync {
            self.live_usage.error = None;
        }
        let id = self.active;
        let payload = wanted.to_payload(sync);
        if let Some(token) = self.send_service("usage", id, payload, cx) {
            self.live_usage.in_flight = Some(InFlight {
                token,
                id,
                query: wanted,
                sync,
            });
            cx.notify();
        }
    }

    pub(crate) fn receive_usage(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_usage.apply_response(id, token, result) {
            if self.page == Page::Usage
                && self.live_usage.dirty
                && self.live_usage.in_flight.is_none()
            {
                self.ensure_live_usage_loaded(cx);
            }
            cx.notify();
        }
    }
}

// ---------------------------------------------------------------------------
// Pure analytics & formatting helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub(crate) struct DayAggregate {
    pub(crate) day_ms: i64,
    pub(crate) total_tokens: f64,
    pub(crate) parts: TokenParts,
    pub(crate) by_agent: BTreeMap<String, TokenParts>,
}

pub(crate) fn aggregate_days(
    summary: &UsageSummary,
    starts: &[i64],
    agent_filter: Option<&str>,
) -> Vec<DayAggregate> {
    let count = starts.len().saturating_sub(1);
    let mut days: Vec<DayAggregate> = (0..count)
        .map(|i| DayAggregate {
            day_ms: starts[i],
            total_tokens: 0.0,
            parts: TokenParts::default(),
            by_agent: BTreeMap::new(),
        })
        .collect();
    for row in &summary.days {
        if let Some(flt) = agent_filter
            && row.agent_id != flt
        {
            continue;
        }
        let Some(slot) = days.get_mut(row.day) else {
            continue;
        };
        slot.total_tokens += row.parts.total_tokens();
        slot.parts.add_assign(&row.parts);
        slot.by_agent
            .entry(row.agent_id.clone())
            .or_default()
            .add_assign(&row.parts);
    }
    days
}

#[derive(Clone, Debug)]
pub(crate) struct FiguresSummary {
    pub(crate) total_tokens: f64,
    pub(crate) parts: TokenParts,
    pub(crate) days_in_range: usize,
    pub(crate) active_days: usize,
    pub(crate) cache_share: Option<f64>,
    pub(crate) priced: bool,
}

pub(crate) fn compute_figures(days: &[DayAggregate], from: i64, to: i64) -> FiguresSummary {
    let mut parts = TokenParts::default();
    let mut total_tokens = 0.0;
    let mut days_in_range = 0;
    let mut active_days = 0;
    let mut priced = false;
    for day in days {
        if day.day_ms < from || day.day_ms >= to {
            continue;
        }
        days_in_range += 1;
        if day.total_tokens <= 0.0 {
            continue;
        }
        active_days += 1;
        total_tokens += day.total_tokens;
        parts.add_assign(&day.parts);
        if day.parts.cost.is_some() {
            priced = true;
        }
    }
    let cache_share = if total_tokens > 0.0 {
        Some((parts.cache_read / total_tokens).clamp(0.0, 1.0))
    } else {
        None
    };
    FiguresSummary {
        total_tokens,
        parts,
        days_in_range,
        active_days,
        cache_share,
        priced,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TrendBucket {
    pub(crate) label: String,
    pub(crate) total: f64,
    pub(crate) by_agent: BTreeMap<String, f64>,
    /// A Saturday or Sunday in a chart of days, shaded behind its bar.
    pub(crate) weekend: bool,
}

pub(crate) fn compute_trend(
    snapshot: &UsageSnapshot,
    days: &[DayAggregate],
    agent_filter: Option<&str>,
    metric: LiveMetric,
    scope: LiveScope,
) -> (TrendUnit, Vec<TrendBucket>, f64) {
    if let (Some(hour_starts), Some(hours_summary)) =
        (&snapshot.hour_starts, &snapshot.hours_summary)
    {
        let hour_aggs = aggregate_days(hours_summary, hour_starts, agent_filter);
        let mut buckets = Vec::with_capacity(hour_aggs.len());
        for h in &hour_aggs {
            let total = h.parts.metric_value(metric, scope).unwrap_or(0.0);
            let mut by_agent = BTreeMap::new();
            for (agent_id, parts) in &h.by_agent {
                let v = parts.metric_value(metric, scope).unwrap_or(0.0);
                if v > 0.0 {
                    by_agent.insert(agent_id.clone(), v);
                }
            }
            buckets.push(TrendBucket {
                label: format_local_hour(h.day_ms),
                total,
                by_agent,
                weekend: false,
            });
        }
        let avg = active_average(&buckets);
        return (TrendUnit::Hour, buckets, avg);
    }

    let in_range: Vec<&DayAggregate> = days
        .iter()
        .filter(|d| d.day_ms >= snapshot.range_from && d.day_ms < snapshot.range_to)
        .collect();
    let unit = if in_range.len() > WEEKLY_DAYS_LIMIT {
        TrendUnit::Month
    } else if in_range.len() > DAILY_BARS_LIMIT {
        TrendUnit::Week
    } else {
        TrendUnit::Day
    };

    let mut buckets: Vec<(i64, TrendBucket)> = Vec::new();
    for day in in_range {
        let bucket_key = match unit {
            TrendUnit::Day | TrendUnit::Hour => day.day_ms,
            TrendUnit::Week => local_week_key(day.day_ms),
            TrendUnit::Month => local_month_key(day.day_ms),
        };
        let needs_new = buckets
            .last()
            .is_none_or(|(last_key, _)| *last_key != bucket_key);
        if needs_new {
            let label = match unit {
                TrendUnit::Month => format_local_month(day.day_ms),
                _ => format_local_short_day(day.day_ms),
            };
            buckets.push((
                bucket_key,
                TrendBucket {
                    label,
                    total: 0.0,
                    by_agent: BTreeMap::new(),
                    weekend: unit == TrendUnit::Day && local_weekday_mon0(day.day_ms) >= 5,
                },
            ));
        }
        let entry = &mut buckets.last_mut().unwrap().1;
        entry.total += day.parts.metric_value(metric, scope).unwrap_or(0.0);
        for (agent_id, parts) in &day.by_agent {
            let v = parts.metric_value(metric, scope).unwrap_or(0.0);
            if v > 0.0 {
                *entry.by_agent.entry(agent_id.clone()).or_insert(0.0) += v;
            }
        }
    }

    let out: Vec<TrendBucket> = buckets.into_iter().map(|(_, b)| b).collect();
    let avg = active_average(&out);
    (unit, out, avg)
}

fn active_average(buckets: &[TrendBucket]) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for b in buckets {
        if b.total > 0.0 {
            sum += b.total;
            count += 1;
        }
    }
    if count > 0 { sum / count as f64 } else { 0.0 }
}

#[derive(Clone, Debug)]
pub(crate) struct BreakdownSlice {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) value: f64,
    pub(crate) share: f64,
    pub(crate) priced: bool,
    pub(crate) drillable: bool,
}

pub(crate) fn compute_breakdown(
    snapshot: &UsageSnapshot,
    figures: &FiguresSummary,
    dim: LiveBreakdownDim,
    agent_filter: Option<&str>,
    metric: LiveMetric,
    scope: LiveScope,
    t: Theme,
) -> Vec<BreakdownSlice> {
    if dim == LiveBreakdownDim::TokenType {
        if metric == LiveMetric::Requests {
            return Vec::new();
        }
        let p = &figures.parts;
        let total = p.total_tokens();
        if total <= 0.0 {
            return Vec::new();
        }
        let mut items = vec![
            ("cacheRead", t.tr("Cache read", "缓存读取"), p.cache_read),
            ("input", t.tr("Input", "输入"), p.input),
            ("cacheWrite", t.tr("Cache write", "缓存写入"), p.cache_write),
            ("output", t.tr("Output", "输出"), p.output),
        ];
        if p.reasoning > 0.0 {
            items.push(("reasoning", t.tr("Reasoning", "推理"), p.reasoning));
        }
        return items
            .into_iter()
            .filter(|(_, _, v)| *v > 0.0)
            .map(|(key, label, v)| BreakdownSlice {
                key: key.into(),
                label: label.into(),
                value: v,
                share: (v / total).clamp(0.0, 1.0),
                priced: true,
                drillable: false,
            })
            .collect();
    }

    struct Acc {
        label: String,
        tokens: f64,
        value: Option<f64>,
    }
    let mut map: BTreeMap<String, Acc> = BTreeMap::new();
    let accumulate =
        |map: &mut BTreeMap<String, Acc>, key: String, label: String, parts: &TokenParts| {
            let tok = parts.total_tokens();
            if tok <= 0.0 {
                return;
            }
            let entry = map.entry(key).or_insert_with(|| Acc {
                label,
                tokens: 0.0,
                value: if metric == LiveMetric::Cost {
                    None
                } else {
                    Some(0.0)
                },
            });
            entry.tokens += tok;
            if let Some(mv) = parts.metric_value(metric, scope) {
                entry.value = Some(entry.value.unwrap_or(0.0) + mv);
            }
        };

    match dim {
        LiveBreakdownDim::Model => {
            for row in &snapshot.summary.models {
                if let Some(flt) = agent_filter
                    && row.agent_id != flt
                {
                    continue;
                }
                let label = if row.model.is_empty() {
                    t.tr("Unknown model", "未知模型").to_string()
                } else {
                    row.model.clone()
                };
                accumulate(&mut map, row.model.clone(), label, &row.parts);
            }
        }
        LiveBreakdownDim::Project => {
            for row in &snapshot.summary.projects {
                if let Some(flt) = agent_filter
                    && row.agent_id != flt
                {
                    continue;
                }
                let named = !row.scratch && row.project.as_deref().is_some_and(|p| !p.is_empty());
                let key = if named {
                    row.project.clone().unwrap_or_default()
                } else {
                    String::new()
                };
                let label = if named {
                    row.name.clone().unwrap_or_else(|| key.clone())
                } else {
                    t.tr("No project", "无项目").to_string()
                };
                accumulate(&mut map, key, label, &row.parts);
            }
        }
        LiveBreakdownDim::Agent => {
            for row in &snapshot.summary.models {
                if let Some(flt) = agent_filter
                    && row.agent_id != flt
                {
                    continue;
                }
                let label = display_agent_name(&row.agent_id, &snapshot.agent_names);
                accumulate(&mut map, row.agent_id.clone(), label, &row.parts);
            }
        }
        LiveBreakdownDim::TokenType => unreachable!(),
    }

    let mut ranked: Vec<(String, Acc)> = map.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.value
            .unwrap_or(-1.0)
            .total_cmp(&a.1.value.unwrap_or(-1.0))
            .then_with(|| b.1.tokens.total_cmp(&a.1.tokens))
    });

    let sum_base: f64 = ranked
        .iter()
        .map(|(_, acc)| {
            if metric == LiveMetric::Cost {
                acc.value.unwrap_or(0.0)
            } else {
                acc.value.unwrap_or(acc.tokens)
            }
        })
        .sum();
    let token_sum: f64 = ranked.iter().map(|(_, acc)| acc.tokens).sum();
    let denom = if sum_base > 0.0 { sum_base } else { token_sum };
    if denom <= 0.0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    let fold = ranked.len() > BREAKDOWN_FOLD_ROWS + 1;
    let take_n = if fold {
        BREAKDOWN_FOLD_ROWS
    } else {
        ranked.len()
    };

    for (key, acc) in ranked.iter().take(take_n) {
        let priced = metric != LiveMetric::Cost || acc.value.is_some();
        let val = if metric == LiveMetric::Cost {
            acc.value.unwrap_or(0.0)
        } else {
            acc.value.unwrap_or(acc.tokens)
        };
        let share_num = if sum_base > 0.0 { val } else { acc.tokens };
        out.push(BreakdownSlice {
            key: key.clone(),
            label: acc.label.clone(),
            value: val,
            share: (share_num / denom).clamp(0.0, 1.0),
            priced,
            drillable: true,
        });
    }

    if fold {
        let rest = &ranked[take_n..];
        let rest_count = rest.len();
        let rest_tokens: f64 = rest.iter().map(|(_, a)| a.tokens).sum();
        let rest_priced = metric != LiveMetric::Cost || rest.iter().any(|(_, a)| a.value.is_some());
        let rest_val: f64 = rest
            .iter()
            .map(|(_, a)| {
                if metric == LiveMetric::Cost {
                    a.value.unwrap_or(0.0)
                } else {
                    a.value.unwrap_or(a.tokens)
                }
            })
            .sum();
        let share_num = if sum_base > 0.0 {
            rest_val
        } else {
            rest_tokens
        };
        let label = match dim {
            LiveBreakdownDim::Model => {
                if t.zh {
                    format!("其他 {rest_count} 个模型")
                } else {
                    format!("{rest_count} other models")
                }
            }
            LiveBreakdownDim::Project => {
                if t.zh {
                    format!("其他 {rest_count} 个项目")
                } else {
                    format!("{rest_count} other projects")
                }
            }
            LiveBreakdownDim::Agent => {
                if t.zh {
                    format!("其他 {rest_count} 个智能体")
                } else {
                    format!("{rest_count} other agents")
                }
            }
            LiveBreakdownDim::TokenType => String::new(),
        };
        out.push(BreakdownSlice {
            key: "__rest__".into(),
            label,
            value: rest_val,
            share: (share_num / denom).clamp(0.0, 1.0),
            priced: rest_priced,
            drillable: false,
        });
    }

    out
}

#[derive(Clone, Debug)]
pub(crate) struct HeatmapCell {
    pub(crate) day_ms: i64,
    pub(crate) tokens: f64,
    pub(crate) requests: u64,
    pub(crate) cost: Option<f64>,
    pub(crate) level: u8,
    pub(crate) in_range: bool,
    pub(crate) future: bool,
    /// 0 is Monday.
    pub(crate) weekday: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct HeatmapData {
    pub(crate) columns: Vec<Vec<Option<HeatmapCell>>>,
    pub(crate) active_days: usize,
    pub(crate) total_days: usize,
    pub(crate) current_streak: usize,
    pub(crate) longest_streak: usize,
}

pub(crate) fn compute_heatmap(
    snapshot: &UsageSnapshot,
    days: &[DayAggregate],
    max_weeks: usize,
) -> HeatmapData {
    let mut totals: Vec<f64> = days
        .iter()
        .filter(|d| d.total_tokens > 0.0)
        .map(|d| d.total_tokens)
        .collect();
    totals.sort_by(|a, b| a.total_cmp(b));
    let q = |p: f64| -> f64 {
        if totals.is_empty() {
            0.0
        } else {
            let idx = ((totals.len() as f64 * p).floor() as usize).min(totals.len() - 1);
            totals[idx]
        }
    };
    let (q1, q2, q3) = (q(0.25), q(0.5), q(0.75));
    let level_of = |v: f64| -> u8 {
        if v <= 0.0 {
            0
        } else if v <= q1 {
            1
        } else if v <= q2 {
            2
        } else if v <= q3 {
            3
        } else {
            4
        }
    };

    // A fixed grid of `max_weeks` Monday-first weeks ending with this week, as on the web page;
    // days without a record are empty cells, days after today are placeholders.
    let by_date: BTreeMap<time::Date, &DayAggregate> = days
        .iter()
        .map(|d| (local_datetime(d.day_ms).date(), d))
        .collect();
    let today = local_datetime(snapshot.today).date();
    let back = i64::from(today.weekday().number_days_from_monday()) + (max_weeks as i64 - 1) * 7;
    let first = today - time::Duration::days(back);

    let mut columns: Vec<Vec<Option<HeatmapCell>>> = Vec::with_capacity(max_weeks);
    let mut active_days = 0usize;
    let mut total_days = 0usize;
    let mut longest_streak = 0usize;
    let mut run = 0usize;
    let mut past: Vec<f64> = Vec::new();
    for w in 0..max_weeks {
        let mut column = Vec::with_capacity(7);
        for d in 0..7 {
            let date = first + time::Duration::days((w * 7 + d) as i64);
            let rec = by_date.get(&date);
            // Prefer the host's own day starts so range and today checks match its boundaries.
            let day_ms = match rec {
                Some(r) => r.day_ms,
                None if date == today => snapshot.today,
                None => local_midnight_ms(date),
            };
            let tokens = rec.map_or(0.0, |r| r.total_tokens);
            let future = date > today;
            if !future {
                total_days += 1;
                past.push(tokens);
                if tokens > 0.0 {
                    active_days += 1;
                    run += 1;
                    longest_streak = longest_streak.max(run);
                } else {
                    run = 0;
                }
            }
            column.push(Some(HeatmapCell {
                day_ms,
                tokens,
                requests: rec.map_or(0, |r| r.parts.requests),
                cost: rec.and_then(|r| r.parts.cost),
                level: level_of(tokens),
                in_range: day_ms >= snapshot.range_from && day_ms < snapshot.range_to,
                future,
                weekday: d,
            }));
        }
        columns.push(column);
    }
    // Today without usage yet does not break the streak.
    let mut tail = past.len();
    if tail > 0 && past[tail - 1] <= 0.0 {
        tail -= 1;
    }
    let mut current_streak = 0usize;
    while tail > 0 && past[tail - 1] > 0.0 {
        current_streak += 1;
        tail -= 1;
    }

    HeatmapData {
        columns,
        active_days,
        total_days,
        current_streak,
        longest_streak,
    }
}

fn local_midnight_ms(date: time::Date) -> i64 {
    let naive = date.midnight();
    let offset = UtcOffset::local_offset_at(naive.assume_utc()).unwrap_or(UtcOffset::UTC);
    (naive.assume_offset(offset).unix_timestamp_nanos() / 1_000_000) as i64
}

#[derive(Clone, Debug)]
pub(crate) struct TimeOfDayData {
    pub(crate) hours: [f64; 24],
    pub(crate) max_val: f64,
    pub(crate) peak_window: Option<(usize, usize)>,
}

pub(crate) fn compute_time_of_day(
    summary: &UsageSummary,
    agent_filter: Option<&str>,
    metric: LiveMetric,
    scope: LiveScope,
) -> TimeOfDayData {
    let mut hours = [0.0_f64; 24];
    for row in &summary.clock {
        if let Some(flt) = agent_filter
            && row.agent_id != flt
        {
            continue;
        }
        if row.hour < 24 {
            hours[row.hour] += row.parts.metric_value(metric, scope).unwrap_or(0.0);
        }
    }
    let max_val = hours.iter().copied().fold(0.0_f64, f64::max);
    let peak_window = if max_val > 0.0 {
        let mut best_start = 0usize;
        let mut best_sum = -1.0_f64;
        for start in 0..24 {
            // The busiest nine hours in a row, as on the web page; it may wrap past midnight.
            let sum: f64 = (0..9).map(|k| hours[(start + k) % 24]).sum();
            if sum > best_sum {
                best_sum = sum;
                best_start = start;
            }
        }
        Some((best_start, (best_start + 9) % 24))
    } else {
        None
    };
    TimeOfDayData {
        hours,
        max_val,
        peak_window,
    }
}

fn local_datetime(ms: i64) -> OffsetDateTime {
    let instant = OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .unwrap_or(OffsetDateTime::UNIX_EPOCH);
    let offset = UtcOffset::local_offset_at(instant).unwrap_or(UtcOffset::UTC);
    instant.to_offset(offset)
}

fn local_weekday_mon0(ms: i64) -> usize {
    local_datetime(ms).weekday().number_days_from_monday() as usize
}

fn local_week_key(ms: i64) -> i64 {
    let wd = local_weekday_mon0(ms) as i64;
    ms - wd * DAY_MS
}

fn local_month_key(ms: i64) -> i64 {
    let dt = local_datetime(ms);
    i64::from(dt.year()) * 12 + i64::from(dt.month() as u8)
}

/// Local (year, month, day) of a timestamp.
pub(crate) fn local_date_parts(ms: i64) -> (i32, u8, u8) {
    let dt = local_datetime(ms);
    (dt.year(), dt.month() as u8, dt.day())
}

pub(crate) fn format_local_date(ms: i64) -> String {
    let dt = local_datetime(ms);
    format!("{:04}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day())
}

fn format_local_short_day(ms: i64) -> String {
    let dt = local_datetime(ms);
    format!("{:02}/{:02}", dt.month() as u8, dt.day())
}

fn format_local_month(ms: i64) -> String {
    let dt = local_datetime(ms);
    format!("{:04}-{:02}", dt.year(), dt.month() as u8)
}

fn format_local_hour(ms: i64) -> String {
    let dt = local_datetime(ms);
    format!("{:02}h", dt.hour())
}

pub(crate) fn format_tokens_compact(value: f64) -> String {
    if value >= 1_000_000_000.0 {
        format!("{:.2}B", value / 1_000_000_000.0)
    } else if value >= 1_000_000.0 {
        format!("{:.2}M", value / 1_000_000.0)
    } else if value >= 1_000.0 {
        let k = value / 1_000.0;
        if k >= 100.0 {
            format!("{k:.0}K")
        } else {
            format!("{k:.1}K")
        }
    } else {
        format!("{:.0}", value.max(0.0))
    }
}

pub(crate) fn format_count_compact(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if value >= 1_000 {
        format!("{:.1}K", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

pub(crate) fn format_cost(cost: f64) -> String {
    if cost > 0.0 && cost < 0.01 {
        "<$0.01".into()
    } else {
        format!("${cost:.2}")
    }
}

pub(crate) fn format_bytes_compact(bytes: u64) -> String {
    const MB: f64 = 1_048_576.0;
    const KB: f64 = 1_024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) fn format_delta_pct(cur: f64, prev: f64) -> Option<String> {
    if prev <= 0.0 {
        return None;
    }
    let pct = ((cur / prev) - 1.0) * 100.0;
    if pct.abs() < 0.5 {
        Some("0%".into())
    } else if pct > 0.0 {
        Some(format!("+{pct:.0}%"))
    } else {
        Some(format!("{pct:.0}%"))
    }
}

pub(crate) fn format_reset_relative(resets_at_ms: i64, now_ms: i64, t: Theme) -> String {
    let left = resets_at_ms.saturating_sub(now_ms);
    if left <= 0 {
        return t.tr("Reset", "已重置").into();
    }
    let minutes = (left / 60_000).max(1);
    let hours = minutes / 60;
    let days = hours / 24;
    if t.zh {
        match (days, hours % 24, minutes % 60) {
            (0, 0, m) => format!("{m} 分钟后重置"),
            (0, h, 0) => format!("{h} 小时后重置"),
            (0, h, m) => format!("{h} 小时 {m} 分后重置"),
            (d, 0, _) => format!("{d} 天后重置"),
            (d, h, _) => format!("{d} 天 {h} 小时后重置"),
        }
    } else {
        match (days, hours % 24, minutes % 60) {
            (0, 0, m) => format!("resets in {m}m"),
            (0, h, 0) => format!("resets in {h}h"),
            (0, h, m) => format!("resets in {h}h {m}m"),
            (d, 0, _) => format!("resets in {d}d"),
            (d, h, _) => format!("resets in {d}d {h}h"),
        }
    }
}

pub(crate) fn live_agent_mark(agent_id: &str) -> &'static str {
    let base = agent_id.split('~').next().unwrap_or(agent_id);
    match base {
        "claude-code" => "ClaudeMark",
        "codex" => "CodexMark",
        "opencode" => "OpenCodeMark",
        "antigravity" => "AntigravityMark",
        "devin" => "DevinMark",
        "copilot" => "CopilotMark",
        _ => "ComputerTerminal01Icon",
    }
}

pub(crate) fn display_agent_name(agent_id: &str, names: &BTreeMap<String, String>) -> String {
    if let Some(name) = names.get(agent_id) {
        return name.clone();
    }
    let base = agent_id.split('~').next().unwrap_or(agent_id);
    match base {
        "claude-code" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "antigravity" => "Antigravity".into(),
        "devin" => "Devin".into(),
        "copilot" => "Copilot".into(),
        "pi" => "Pi".into(),
        "cline" => "Cline".into(),
        "deepseek" => "DeepSeek".into(),
        _ => agent_id.to_string(),
    }
}

pub(crate) fn usage_error_label(code: &str, t: Theme) -> &'static str {
    match code {
        "connecting" => t.tr("Connecting to local services…", "正在连接本机服务…"),
        "project_unavailable" | "invalid_path" => t.tr(
            "Selected project is no longer available.",
            "所选项目已不可用。",
        ),
        "invalid_request" | "unexpected_field" | "unsupported_op" => t.tr(
            "The usage request could not be processed.",
            "无法处理该用量请求。",
        ),
        "invalid_response" | "unsupported_version" => t.tr(
            "Received an incompatible usage response from the local host.",
            "本地主机返回了不兼容的用量响应。",
        ),
        _ => t.tr(
            "Could not read usage from the local host. Retry to try again.",
            "无法从本地主机读取用量数据，请点击重试。",
        ),
    }
}

#[cfg(any(test, feature = "visual-tests"))]
pub(crate) mod fixture {
    use super::*;

    pub(crate) fn sample_snapshot_json() -> Value {
        let day0: i64 = 1_700_000_000_000;
        let day1 = day0 + DAY_MS;
        let day2 = day1 + DAY_MS;
        let day3 = day2 + DAY_MS;
        json!({
            "action": "load",
            "generatedAt": day2 + 3_600_000,
            "today": day2,
            "range": "7",
            "scope": "computer",
            "rangeFrom": day0,
            "rangeTo": day3,
            "compareKind": "before",
            "compareFrom": day0 - 3 * DAY_MS,
            "compareTo": day0,
            "starts": [day0, day1, day2, day3],
            "hourStarts": null,
            "summary": {
                "days": [
                    {
                        "day": 0, "agentId": "codex",
                        "input": 1000, "output": 500, "reasoning": 0,
                        "cacheRead": 2000, "cacheWrite": 100,
                        "requests": 3, "turns": 2, "cost": 0.15,
                        "unpricedTokens": 0, "cacheSaved": 0.05
                    },
                    {
                        "day": 2, "agentId": "claude-code",
                        "input": 2000, "output": 1000, "reasoning": 0,
                        "cacheRead": 4000, "cacheWrite": 200,
                        "requests": 5, "turns": 3, "cost": 0.30,
                        "unpricedTokens": 0, "cacheSaved": 0.10
                    }
                ],
                "clock": [
                    {
                        "hour": 14, "agentId": "codex",
                        "input": 1000, "output": 500, "reasoning": 0,
                        "cacheRead": 2000, "cacheWrite": 100,
                        "requests": 3, "turns": 2, "cost": 0.15,
                        "unpricedTokens": 0, "cacheSaved": 0.05
                    }
                ],
                "models": [
                    {
                        "agentId": "claude-code", "model": "claude-sonnet-4-5",
                        "input": 2000, "output": 1000, "reasoning": 0,
                        "cacheRead": 4000, "cacheWrite": 200,
                        "requests": 5, "turns": 3, "cost": 0.30,
                        "unpricedTokens": 0, "cacheSaved": 0.10
                    },
                    {
                        "agentId": "codex", "model": "gpt-5.2-codex",
                        "input": 1000, "output": 500, "reasoning": 0,
                        "cacheRead": 2000, "cacheWrite": 100,
                        "requests": 3, "turns": 2, "cost": 0.15,
                        "unpricedTokens": 0, "cacheSaved": 0.05
                    }
                ],
                "projects": [
                    {
                        "agentId": "codex", "project": "/work/kettu", "name": "kettu",
                        "scratch": false,
                        "input": 1000, "output": 500, "reasoning": 0,
                        "cacheRead": 2000, "cacheWrite": 100,
                        "requests": 3, "turns": 2, "cost": 0.15,
                        "unpricedTokens": 0, "cacheSaved": 0.05
                    }
                ],
                "sources": { "codex": "kettu", "claude-code": "log" },
                "first": day0,
                "agents": ["claude-code", "codex"],
                "pricesAsOf": "2026-04-01"
            },
            "hoursSummary": null,
            "sameTimeSummary": null,
            "status": {
                "fromComputer": true,
                "scanning": null,
                "unavailable": false,
                "latestSyncedAt": day2,
                "foundAgents": ["claude-code"],
                "logEarliest": day0
            },
            "limits": [
                {
                    "id": "codex",
                    "agentId": "codex",
                    "harnessId": "codex",
                    "name": "Codex",
                    "tier": "Plus",
                    "limits": [
                        {
                            "window": "five_hour",
                            "label": "5-hour",
                            "state": "ok",
                            "usedPercent": 22.0,
                            "resetsAt": day2 + 7_200_000
                        }
                    ]
                }
            ],
            "agentNames": { "codex": "Codex", "claude-code": "Claude Code" }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::sample_snapshot_json;
    use super::*;

    #[test]
    fn stale_tokens_and_mismatched_ids_are_dropped() {
        let mut state = State::default();
        let q = state.current_query();
        state.in_flight = Some(InFlight {
            token: 10,
            id: 2,
            query: q.clone(),
            sync: false,
        });
        assert!(!state.apply_response(2, 9, Ok(sample_snapshot_json())));
        assert!(!state.apply_response(1, 10, Ok(sample_snapshot_json())));
        assert!(state.snapshot.is_none());
        assert!(state.in_flight.is_some());

        assert!(state.apply_response(2, 10, Ok(sample_snapshot_json())));
        assert!(state.snapshot.is_some());
        assert!(state.in_flight.is_none());
        assert_eq!(state.loaded_query, Some(q));
        assert!(state.error.is_none());
    }

    #[test]
    fn error_records_failed_query_and_never_replaces_snapshot() {
        let mut state = State::default();
        let q = state.current_query();
        state.in_flight = Some(InFlight {
            token: 1,
            id: 0,
            query: q.clone(),
            sync: false,
        });
        assert!(state.apply_response(0, 1, Ok(sample_snapshot_json())));

        state.range = LiveRange::Days30;
        let q2 = state.current_query();
        state.in_flight = Some(InFlight {
            token: 2,
            id: 0,
            query: q2.clone(),
            sync: false,
        });
        assert!(state.apply_response(0, 2, Err("request_failed".into())));
        assert!(state.snapshot.is_some());
        assert_eq!(state.failed_query, Some(q2));
        assert_eq!(state.error.as_deref(), Some("request_failed"));
    }

    #[test]
    fn push_events_mark_dirty_and_update_status_and_limits() {
        let mut state = State::default();
        let q = state.current_query();
        state.in_flight = Some(InFlight {
            token: 1,
            id: 0,
            query: q,
            sync: false,
        });
        assert!(state.apply_response(0, 1, Ok(sample_snapshot_json())));

        assert!(state.apply_response(0, 0, Ok(json!({ "event": "changed" }))));
        assert!(state.dirty);

        assert!(state.apply_response(
            0,
            0,
            Ok(json!({
                "event": "status",
                "status": {
                    "fromComputer": true,
                    "scanning": { "bytes": 1000, "doneBytes": 500 },
                    "unavailable": false
                }
            }))
        ));
        assert_eq!(
            state
                .status()
                .and_then(|s| s.scanning.as_ref())
                .map(|p| p.done_bytes),
            Some(500)
        );

        assert!(state.apply_response(
            0,
            0,
            Ok(json!({
                "event": "limits",
                "agentId": "codex",
                "name": "Codex",
                "cards": []
            }))
        ));
        assert!(state.snapshot.as_ref().unwrap().limits.is_empty());
    }

    #[test]
    fn figures_trend_breakdown_heatmap_and_clock_compute_real_data() {
        let snap: UsageSnapshot = serde_json::from_value(sample_snapshot_json()).unwrap();
        let days = aggregate_days(&snap.summary, &snap.starts, None);
        let figs = compute_figures(&days, snap.range_from, snap.range_to);
        assert_eq!(figs.active_days, 2);
        assert_eq!(figs.total_tokens, 10_800.0);
        assert_eq!(figs.parts.requests, 8);
        assert!((figs.parts.cost.unwrap() - 0.45).abs() < 1e-6);

        let filtered = aggregate_days(&snap.summary, &snap.starts, Some("codex"));
        let figs_codex = compute_figures(&filtered, snap.range_from, snap.range_to);
        assert_eq!(figs_codex.active_days, 1);
        assert_eq!(figs_codex.total_tokens, 3_600.0);

        let (unit, bars, avg) =
            compute_trend(&snap, &days, None, LiveMetric::Tokens, LiveScope::Computer);
        assert_eq!(unit, TrendUnit::Day);
        assert_eq!(bars.len(), 3);
        assert!((avg - 5_400.0).abs() < 1e-6);

        let heat = compute_heatmap(&snap, &days, 10);
        assert_eq!(heat.active_days, 2);
        assert_eq!(heat.current_streak, 1);
        assert_eq!(heat.longest_streak, 1);
        // A fixed grid of whole weeks ending with today's week; later days are placeholders.
        assert_eq!(heat.columns.len(), 10);
        let cells: Vec<&HeatmapCell> = heat.columns.iter().flatten().flatten().collect();
        assert_eq!(cells.len(), 70);
        let today = cells.iter().position(|c| c.day_ms == snap.today).unwrap();
        assert!(today >= 63);
        assert!(cells[..=today].iter().all(|c| !c.future));
        assert!(cells[today + 1..].iter().all(|c| c.future));
        assert_eq!(heat.total_days, today + 1);

        let tod = compute_time_of_day(&snap.summary, None, LiveMetric::Tokens, LiveScope::Computer);
        assert_eq!(tod.hours[14], 3_600.0);
        assert!(tod.peak_window.is_some());
    }
}
