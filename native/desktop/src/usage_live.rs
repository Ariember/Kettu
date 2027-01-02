//! Live usage state, host service responses and pure analytics for GPUI `--live`.
use std::collections::{BTreeMap, BTreeSet};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};
use time::{OffsetDateTime, UtcOffset};

use crate::{Page, Workbench, settings::TokenUnit, ui::Theme};

const DAY_MS: i64 = 86_400_000;
const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;
const DAILY_BARS_LIMIT: usize = 92;
const WEEKLY_DAYS_LIMIT: usize = 731;
const BREAKDOWN_FOLD_ROWS: usize = 5;
const PACE_FROM: f64 = 0.05;
const RESETS_AHEAD_MS: i64 = 7 * DAY_MS;
const RESETS_AHEAD_MAX: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveUsageView {
    #[default]
    Usage,
    Quota,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum QuotaSortMode {
    #[default]
    Risk,
    Reset,
    Name,
    Custom,
}

impl QuotaSortMode {
    pub(crate) const ALL: [Self; 4] = [Self::Risk, Self::Reset, Self::Name, Self::Custom];

    pub(crate) fn as_wire(self) -> &'static str {
        match self {
            Self::Risk => "risk",
            Self::Reset => "reset",
            Self::Name => "name",
            Self::Custom => "custom",
        }
    }

    pub(crate) fn label(self, t: Theme) -> &'static str {
        match self {
            Self::Risk => t.tr("Risk", "按风险"),
            Self::Reset => t.tr("Soonest reset", "按重置时间"),
            Self::Name => t.tr("Name", "按名称"),
            Self::Custom => t.tr("Custom order", "自定义顺序"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LiveRange {
    #[default]
    Today,
    Days7,
    Days30,
    Days90,
    Year,
    All,
    Custom,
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
            Self::Custom => "custom",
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
            Self::Custom => t.tr("Custom", "自定义"),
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
    pub(crate) custom_from: Option<i64>,
    pub(crate) custom_to: Option<i64>,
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
        if self.range == LiveRange::Custom
            && let (Some(from), Some(to)) = (self.custom_from, self.custom_to)
        {
            obj.insert("from".into(), json!(from));
            obj.insert("to".into(), json!(to));
        }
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

#[derive(Clone, Debug, Default, Deserialize, serde::Serialize)]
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
    pub(crate) unknown_requests: u64,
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
        self.unknown_requests = self.unknown_requests.saturating_add(other.unknown_requests);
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
    #[serde(default)]
    pub(crate) has_log_error: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanAmount {
    pub(crate) used: f64,
    pub(crate) total: f64,
    pub(crate) unit: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanBalance {
    pub(crate) label: String,
    pub(crate) amount: f64,
    pub(crate) currency: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanLimit {
    #[serde(default)]
    pub(crate) window: String,
    pub(crate) label: String,
    pub(crate) state: String,
    pub(crate) used_percent: Option<f64>,
    pub(crate) resets_at: Option<i64>,
    #[serde(default)]
    pub(crate) observed_at: i64,
    /// The model pool column, such as Antigravity's "Gemini"; none for a single-ring card.
    #[serde(default)]
    pub(crate) pool: Option<String>,
    #[serde(default)]
    pub(crate) amount: Option<PlanAmount>,
    #[serde(default)]
    pub(crate) models: Vec<String>,
    #[serde(default)]
    pub(crate) extra_usage: bool,
    #[serde(default)]
    pub(crate) kind: Option<String>,
    #[serde(default)]
    pub(crate) count: Option<u64>,
    #[serde(default)]
    pub(crate) scope: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuotaProvenance {
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) winner: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CardProvenanceMeta {
    pub(crate) provenance: Vec<QuotaProvenance>,
    pub(crate) merged_external_count: usize,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePlanCardMeta {
    #[serde(default)]
    id: String,
    #[serde(default)]
    agent_id: String,
    #[serde(default)]
    provenance: Vec<QuotaProvenance>,
    #[serde(default)]
    merged_external_count: usize,
}

fn extract_card_provenance(value: &Value) -> BTreeMap<String, CardProvenanceMeta> {
    let mut out = BTreeMap::new();
    let Some(items) = value.get("limits").and_then(Value::as_array) else {
        return out;
    };
    for item in items {
        let Ok(meta) = serde_json::from_value::<WirePlanCardMeta>(item.clone()) else {
            continue;
        };
        if meta.provenance.is_empty() && meta.merged_external_count == 0 {
            continue;
        }
        let key = if meta.id.is_empty() {
            meta.agent_id
        } else {
            meta.id
        };
        if !key.is_empty() {
            out.insert(
                key,
                CardProvenanceMeta {
                    provenance: meta.provenance,
                    merged_external_count: meta.merged_external_count,
                },
            );
        }
    }
    out
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanCard {
    #[serde(default)]
    pub(crate) id: String,
    pub(crate) agent_id: String,
    pub(crate) harness_id: String,
    #[serde(default)]
    pub(crate) agent_name: Option<String>,
    pub(crate) name: String,
    pub(crate) tier: Option<String>,
    #[serde(default)]
    pub(crate) limits: Vec<PlanLimit>,
    #[serde(default)]
    pub(crate) balances: Vec<PlanBalance>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalQuotaSource {
    pub(crate) source_key: String,
    #[serde(default)]
    pub(crate) provider_id: Option<String>,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) read_at: Option<i64>,
    #[serde(default)]
    pub(crate) has_error: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalQuotaCard {
    #[serde(default)]
    pub(crate) key: String,
    #[serde(default)]
    pub(crate) skip_in_ring: bool,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) brand: Option<String>,
    #[serde(default)]
    pub(crate) tier: Option<String>,
    #[serde(default)]
    pub(crate) pooled_count: Option<u32>,
    #[serde(default)]
    pub(crate) limits: Vec<PlanLimit>,
    #[serde(default)]
    pub(crate) balances: Vec<PlanBalance>,
    #[serde(default)]
    pub(crate) state: String,
    #[serde(default)]
    pub(crate) has_error: bool,
    #[serde(default)]
    pub(crate) active_route: bool,
    #[serde(default)]
    pub(crate) provenance: Vec<QuotaProvenance>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalQuotaGroup {
    pub(crate) source: ExternalQuotaSource,
    #[serde(default)]
    pub(crate) cards: Vec<ExternalQuotaCard>,
    #[serde(default)]
    pub(crate) merged_count: usize,
    #[serde(default)]
    pub(crate) hidden_because_all_merged: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExternalQuotas {
    #[serde(default)]
    pub(crate) groups: Vec<ExternalQuotaGroup>,
    #[serde(default)]
    pub(crate) hidden_merged_count: usize,
    #[serde(default)]
    pub(crate) total_merged_count: usize,
}

impl ExternalQuotaGroup {
    pub(crate) fn plan_cards(&self, ring_only: bool) -> impl Iterator<Item = PlanCard> + '_ {
        self.cards
            .iter()
            .filter(move |card| {
                !self.hidden_because_all_merged
                    && self.source.state != "disabled"
                    && (!ring_only || !card.skip_in_ring)
                    && (!card.limits.is_empty() || !card.balances.is_empty())
            })
            .map(|card| {
                let brand = card.brand.as_deref().unwrap_or("custom");
                PlanCard {
                    id: format!("external:{}:{}", self.source.source_key, card.key),
                    agent_id: brand.to_owned(),
                    harness_id: brand.to_owned(),
                    agent_name: Some(card.title.clone()),
                    name: card.title.clone(),
                    tier: card.tier.clone(),
                    limits: card.limits.clone(),
                    balances: card.balances.clone(),
                }
            })
    }
}

impl PlanCard {
    pub(crate) fn card_key(&self) -> &str {
        if self.id.is_empty() {
            &self.agent_id
        } else {
            &self.id
        }
    }

    pub(crate) fn display_agent_name(&self) -> &str {
        self.agent_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuotaPrefs {
    #[serde(default)]
    pub(crate) quota_sort: QuotaSortMode,
    #[serde(default)]
    pub(crate) card_order: Vec<String>,
    #[serde(default)]
    pub(crate) ring_sources: Vec<String>,
    #[serde(default)]
    pub(crate) collapsed_sources: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LimitsResponse {
    #[serde(default)]
    refresh_failed: bool,
    #[serde(default)]
    limits: Vec<PlanCard>,
    #[serde(default)]
    external_quotas: ExternalQuotas,
    #[serde(default)]
    quota_prefs: Option<QuotaPrefs>,
    #[serde(default)]
    agent_names: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveQuotaPrefsResponse {
    quota_prefs: QuotaPrefs,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageSnapshot {
    pub(crate) generated_at: i64,
    pub(crate) today: i64,
    pub(crate) range_from: i64,
    pub(crate) range_to: i64,
    #[serde(default)]
    pub(crate) clock_from: i64,
    #[serde(default)]
    pub(crate) clock_to: i64,
    pub(crate) compare_kind: String,
    pub(crate) compare_from: i64,
    pub(crate) compare_to: i64,
    #[serde(default)]
    pub(crate) starts: Vec<i64>,
    #[serde(default)]
    pub(crate) hour_starts: Option<Vec<i64>>,
    pub(crate) summary: UsageSummary,
    #[serde(default)]
    pub(crate) recent_days: Option<Vec<DayUsage>>,
    #[serde(default)]
    pub(crate) hours_summary: Option<UsageSummary>,
    #[serde(default)]
    pub(crate) same_time_summary: Option<UsageSummary>,
    pub(crate) status: UsageStatus,
    #[serde(default)]
    pub(crate) limits: Vec<PlanCard>,
    #[serde(default)]
    pub(crate) external_quotas: ExternalQuotas,
    #[serde(default)]
    pub(crate) quota_prefs: Option<QuotaPrefs>,
    #[serde(default)]
    pub(crate) unreported_agents: Vec<String>,
    #[serde(default)]
    pub(crate) agent_names: BTreeMap<String, String>,
}

impl UsageSnapshot {
    pub(crate) fn overview_days(&self) -> Vec<DayAggregate> {
        let start = self.starts.len().saturating_sub(31);
        let (rows, offset) = match &self.recent_days {
            Some(recent) => (recent, 0),
            None => (&self.summary.days, start),
        };
        aggregate_rows(rows, &self.starts[start..], offset, None)
    }

    pub(crate) fn clock_span(&self) -> (i64, i64) {
        if self.clock_to > self.clock_from {
            (self.clock_from, self.clock_to)
        } else {
            (self.range_from, self.range_to)
        }
    }

    pub(crate) fn clock_days(&self) -> usize {
        let (from, to) = self.clock_span();
        ((to - from) as f64 / DAY_MS as f64).round().max(1.0) as usize
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum PushEvent {
    Changed,
    ExternalQuotasChanged,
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
    keep_quotas: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UsagePicker {
    Agent,
    Source,
    Export,
    QuotaSort,
    DateRange,
}

#[derive(Default)]
pub(crate) struct State {
    pub(crate) view: LiveUsageView,
    pub(crate) range: LiveRange,
    pub(crate) custom_from_ms: Option<i64>,
    pub(crate) custom_to_ms: Option<i64>,
    pub(crate) custom_draft_from_ms: Option<i64>,
    pub(crate) custom_calendar_ym: Option<(i32, u8)>,
    pub(crate) scope: LiveScope,
    pub(crate) metric: LiveMetric,
    pub(crate) agent_filter: Option<String>,
    pub(crate) model_filter: Option<String>,
    pub(crate) project_filter: Option<String>,
    pub(crate) selected_day_ms: Option<i64>,
    pub(crate) breakdown_expanded: bool,
    pub(crate) plan_limits_expanded: bool,
    pub(crate) hidden_trend_agents: Vec<String>,
    /// The open header menu and where it was opened.
    pub(crate) picker: Option<(UsagePicker, gpui::Point<gpui::Pixels>)>,
    pub(crate) snapshot: Option<UsageSnapshot>,
    pub(crate) plan_cards: Vec<PlanCard>,
    pub(crate) plan_card_provenance: BTreeMap<String, CardProvenanceMeta>,
    pub(crate) plan_agent_names: BTreeMap<String, String>,
    pub(crate) external_quotas: ExternalQuotas,
    pub(crate) quota_sort: QuotaSortMode,
    pub(crate) card_order: Vec<String>,
    pub(crate) collapsed_external_sources: BTreeSet<String>,
    pub(crate) ring_external_sources: BTreeSet<String>,
    pub(crate) plan_first_focus: Option<gpui::FocusHandle>,
    pub(crate) prefs_in_flight: Option<(u32, usize)>,
    pub(crate) limits_in_flight: Option<(u32, usize)>,
    pub(crate) external_in_flight: Option<(u32, usize)>,
    pub(crate) limits_loaded: bool,
    pub(crate) limits_failed: bool,
    pub(crate) external_failed: bool,
    pending_limit_agents: BTreeSet<String>,
    pub(crate) external_dirty: bool,
    pub(crate) last_expired_refresh: Option<String>,
    pub(crate) status_override: Option<UsageStatus>,
    pub(crate) error: Option<String>,
    pub(crate) dirty: bool,
    pub(crate) in_flight: Option<InFlight>,
    pub(crate) loaded_query: Option<UsageQuery>,
    pub(crate) failed_query: Option<UsageQuery>,
}

impl State {
    pub(crate) fn plan_cards(&self) -> &[PlanCard] {
        self.snapshot
            .as_ref()
            .map_or(self.plan_cards.as_slice(), |s| s.limits.as_slice())
    }

    pub(crate) fn card_provenance(&self, card_key: &str) -> Option<&CardProvenanceMeta> {
        self.plan_card_provenance.get(card_key)
    }

    pub(crate) fn external_quotas(&self) -> &ExternalQuotas {
        self.snapshot
            .as_ref()
            .map_or(&self.external_quotas, |s| &s.external_quotas)
    }

    pub(crate) fn is_refreshing_quotas(&self) -> bool {
        self.limits_in_flight.is_some() || self.external_in_flight.is_some()
    }

    pub(crate) fn current_query(&self) -> UsageQuery {
        let (range, custom_from, custom_to) =
            match (self.range, self.custom_from_ms, self.custom_to_ms) {
                (LiveRange::Custom, Some(from), Some(to)) => {
                    (LiveRange::Custom, Some(from), Some(to))
                }
                (LiveRange::Custom, _, _) => (LiveRange::Days7, None, None),
                (other, _, _) => (other, None, None),
            };
        UsageQuery {
            range,
            custom_from,
            custom_to,
            scope: self.scope,
            model: self.model_filter.clone(),
            project: self.project_filter.clone(),
            first_day: 1,
        }
    }

    fn apply_quota_prefs(&mut self, prefs: QuotaPrefs) {
        if self.prefs_in_flight.is_some() {
            return;
        }
        self.quota_sort = prefs.quota_sort;
        self.card_order = prefs.card_order;
        self.ring_external_sources = prefs.ring_sources.into_iter().collect();
        self.collapsed_external_sources = prefs.collapsed_sources.into_iter().collect();
    }

    pub(crate) fn status(&self) -> Option<&UsageStatus> {
        self.status_override
            .as_ref()
            .or_else(|| self.snapshot.as_ref().map(|s| &s.status))
    }

    pub(crate) fn can_export(&self) -> bool {
        !self.is_loading()
            && self.error.is_none()
            && self.snapshot.is_some()
            && self.loaded_query.as_ref() == Some(&self.current_query())
            && !self.status().is_some_and(|s| s.unavailable)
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

        if self.prefs_in_flight == Some((token, id)) {
            self.prefs_in_flight = None;
            if let Ok(value) = result
                && let Ok(parsed) = serde_json::from_value::<SaveQuotaPrefsResponse>(value)
            {
                self.apply_quota_prefs(parsed.quota_prefs);
                return true;
            }
            return false;
        }

        let limits = self.limits_in_flight == Some((token, id));
        if limits || self.external_in_flight == Some((token, id)) {
            let failed = if limits {
                self.limits_in_flight = None;
                &mut self.limits_failed
            } else {
                self.external_in_flight = None;
                &mut self.external_failed
            };
            let Ok(value) = result else {
                *failed = true;
                return true;
            };
            let provenance = extract_card_provenance(&value);
            let Ok(parsed) = serde_json::from_value::<LimitsResponse>(value) else {
                *failed = true;
                return true;
            };
            *failed = parsed.refresh_failed;
            if let Some(pending) = &mut self.in_flight {
                pending.keep_quotas = true;
            }
            self.plan_cards = parsed.limits.clone();
            self.plan_card_provenance = provenance;
            self.plan_agent_names = parsed.agent_names.clone();
            self.external_quotas = parsed.external_quotas.clone();
            if let Some(prefs) = parsed.quota_prefs {
                self.apply_quota_prefs(prefs);
            }
            self.limits_loaded = true;
            self.external_dirty = false;
            if let Some(snap) = &mut self.snapshot {
                snap.limits = parsed.limits;
                snap.external_quotas = parsed.external_quotas;
                snap.agent_names.extend(parsed.agent_names);
            }
            return true;
        }

        let Some(pending) = &self.in_flight else {
            return false;
        };
        if pending.token != token || pending.id != id {
            return false;
        }
        let query = pending.query.clone();
        let keep_quotas = pending.keep_quotas;
        self.in_flight = None;

        match result {
            Ok(value) => {
                let provenance = extract_card_provenance(&value);
                match serde_json::from_value::<UsageSnapshot>(value) {
                    Ok(mut snapshot) => {
                        if let Some(agent_id) = &self.agent_filter
                            && !snapshot.summary.agents.iter().any(|a| a == agent_id)
                        {
                            self.agent_filter = None;
                        }
                        if let Some(prefs) = snapshot.quota_prefs.clone() {
                            self.apply_quota_prefs(prefs);
                        }
                        self.status_override = Some(snapshot.status.clone());
                        // History imports and quota probes finish on independent workers.
                        if keep_quotas {
                            snapshot.limits = self.plan_cards.clone();
                            snapshot.external_quotas = self.external_quotas.clone();
                            snapshot.agent_names.extend(self.plan_agent_names.clone());
                        } else {
                            self.plan_cards = snapshot.limits.clone();
                            self.plan_card_provenance = provenance;
                            self.plan_agent_names = snapshot.agent_names.clone();
                            self.external_quotas = snapshot.external_quotas.clone();
                        }
                        self.limits_loaded = true;
                        self.external_dirty = false;
                        self.snapshot = Some(snapshot);
                        self.loaded_query = Some(query);
                        self.failed_query = None;
                        self.error = self
                            .status()
                            .is_some_and(|s| s.has_log_error)
                            .then(|| "log_read_failed".to_owned());
                        true
                    }
                    Err(_) => {
                        self.failed_query = Some(query);
                        self.error = Some("invalid_response".into());
                        true
                    }
                }
            }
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
            PushEvent::ExternalQuotasChanged => {
                self.external_dirty = true;
                true
            }
            PushEvent::Status { status } => {
                let prev = self.status();
                let from_changed = prev.is_some_and(|p| p.from_computer != status.from_computer);
                let scan_finished =
                    prev.is_some_and(|p| p.scanning.is_some()) && status.scanning.is_none();
                if from_changed || scan_finished {
                    self.dirty = true;
                }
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
                if let Some(display) = &name {
                    self.plan_agent_names
                        .insert(agent_id.clone(), display.clone());
                }
                self.plan_cards.retain(|c| c.agent_id != agent_id);
                self.plan_cards.extend(cards.iter().cloned());
                self.limits_loaded = true;
                if let Some(snap) = &mut self.snapshot {
                    if let Some(display) = name {
                        snap.agent_names.insert(agent_id.clone(), display);
                    }
                    snap.limits.retain(|c| c.agent_id != agent_id);
                    snap.limits.extend(cards);
                }
                true
            }
        }
    }
}

impl Workbench {
    /// Lightweight read of every agent's plan limits and balances without querying usage history.
    /// Also initializes the host's UsageService so `agent.status` limit updates push live.
    pub(crate) fn ensure_live_plan_limits_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_usage.limits_loaded
            || self.live_usage.limits_in_flight.is_some()
        {
            return;
        }
        let id = self.active;
        if let Some(token) = self.send_service("usage", id, json!({ "action": "limits" }), cx) {
            self.live_usage.limits_in_flight = Some((token, id));
        }
    }

    /// Reads plan limits and asks eligible agents to refresh.
    pub(crate) fn refresh_live_plan_limits(
        &mut self,
        agent_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("limits"));
        payload.insert("refresh".into(), json!(true));
        if let Some(agent_id) = agent_id.filter(|s| !s.is_empty()) {
            payload.insert("agentId".into(), json!(agent_id));
        }
        let id = self.active;
        if let Some(token) = self.send_service("usage", id, Value::Object(payload), cx) {
            self.live_usage.limits_in_flight = Some((token, id));
        }
    }

    /// Idempotent on-demand load invoked from the Usage page render path.
    /// Only import local logs on entry or after a committed turn, with the setting enabled.
    pub(crate) fn ensure_live_usage_loaded(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let wanted = self.live_usage.current_query();
        let dirty = self.live_usage.dirty;
        if let Some(in_flight) = &self.live_usage.in_flight
            && in_flight.query == wanted
        {
            return;
        }
        if !dirty
            && (self.live_usage.loaded_query.as_ref() == Some(&wanted)
                || self.live_usage.failed_query.as_ref() == Some(&wanted))
        {
            return;
        }
        let sync = self.native_host()
            && !self.is_remote_workspace()
            && self.page == Page::Usage
            && self.settings.usage_local_scan
            && dirty
            && self.live_usage.snapshot.is_some();
        self.send_usage_query(wanted, sync, cx);
    }

    pub(crate) fn request_live_usage(&mut self, sync: bool, cx: &mut Context<Self>) {
        if self.demo && self.live.is_none() {
            cx.notify();
            return;
        }
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        if !sync {
            self.live_usage.error = None;
        }
        self.send_usage_query(self.live_usage.current_query(), sync, cx);
        cx.notify();
    }

    fn send_usage_query(&mut self, wanted: UsageQuery, sync: bool, cx: &mut Context<Self>) {
        self.live_usage.dirty = false;
        self.live_usage.failed_query = None;
        let id = self.active;
        let payload = wanted.to_payload(sync);
        if let Some(token) = self.send_service("usage", id, payload, cx) {
            self.live_usage.in_flight = Some(InFlight {
                token,
                id,
                query: wanted,
                sync,
                keep_quotas: false,
            });
        }
    }

    pub(crate) fn enable_usage_from_computer(&mut self, cx: &mut Context<Self>) {
        if !self.live_settings.loaded() || !self.services_ready() {
            return;
        }
        if !self.settings.usage_local_scan {
            self.settings.usage_local_scan = true;
            self.sync_live_settings(cx);
        }
        self.live_usage.dirty = true;
        cx.notify();
    }

    /// Loads the cached external quota snapshot from the host without forcing upstream reads.
    pub(crate) fn load_live_external_quotas(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_usage.external_in_flight.is_some()
        {
            return;
        }
        self.live_usage.external_dirty = false;
        let id = self.active;
        if let Some(token) =
            self.send_service("usage", id, json!({ "action": "externalQuotas" }), cx)
        {
            self.live_usage.external_in_flight = Some((token, id));
        }
    }

    /// Actively refreshes one or all external quota sources on the host.
    pub(crate) fn refresh_live_external_quotas(
        &mut self,
        source_key: Option<&str>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        self.live_usage.external_dirty = false;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("refreshExternalQuotas"));
        if let Some(sk) = source_key.filter(|s| !s.is_empty()) {
            payload.insert("sourceKey".into(), json!(sk));
        }
        if force {
            payload.insert("force".into(), json!(true));
        }
        let id = self.active;
        if let Some(token) = self.send_service("usage", id, Value::Object(payload), cx) {
            self.live_usage.external_in_flight = Some((token, id));
            cx.notify();
        }
    }

    /// Persists quota sort mode, custom card order, and external-source ring/collapse preferences
    /// to the profile's dedicated `usage-quota-prefs.json` without changing shared settings schema.
    pub(crate) fn save_live_quota_prefs(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || !self.services_ready() {
            return;
        }
        let ring_sources: Vec<String> = self
            .live_usage
            .ring_external_sources
            .iter()
            .cloned()
            .collect();
        let collapsed_sources: Vec<String> = self
            .live_usage
            .collapsed_external_sources
            .iter()
            .cloned()
            .collect();
        let payload = json!({
            "action": "saveQuotaPrefs",
            "quotaSort": self.live_usage.quota_sort.as_wire(),
            "cardOrder": self.live_usage.card_order,
            "ringSources": ring_sources,
            "collapsedSources": collapsed_sources,
        });
        let id = self.active;
        if let Some(token) = self.send_service("usage", id, payload, cx) {
            self.live_usage.prefs_in_flight = Some((token, id));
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
        let local = self.native_host() && !self.is_remote_workspace();
        if local && token == 0 && result.is_err() {
            self.notice(
                self.theme
                    .tr("Could not save this turn's usage.", "未能保存本轮用量。"),
                cx,
            );
            return;
        }
        // Paint the saved figures first, so an import failure never hides the plan tab.
        let initial_read = local
            && self.page == Page::Usage
            && self.live_usage.snapshot.is_none()
            && self
                .live_usage
                .in_flight
                .as_ref()
                .is_some_and(|load| !load.sync && load.id == id && load.token == token);
        let recorded =
            local && token == 0 && result.as_ref().is_ok_and(|v| v["event"] == "changed");
        let agent = if recorded {
            result
                .as_ref()
                .ok()
                .and_then(|v| v["agentId"].as_str())
                .map(str::to_owned)
        } else if local
            && !self.live_usage.limits_loaded
            && self.live_usage.limits_in_flight == Some((token, id))
        {
            Some(self.sessions[self.active].live.agent_id.clone())
        } else {
            None
        };
        if self.live_usage.apply_response(id, token, result) {
            if initial_read
                && self.settings.usage_local_scan
                && self.live_usage.status().is_some_and(|s| s.from_computer)
            {
                self.live_usage.dirty = true;
            }
            if recorded {
                self.refresh_today(cx);
            }
            if let Some(agent) = agent
                && (recorded || self.live_usage.limits_loaded)
                && matches!(agent.split('~').next(), Some("codex" | "antigravity"))
            {
                self.live_usage.pending_limit_agents.insert(agent);
            }
            if local
                && self.live_usage.limits_in_flight.is_none()
                && let Some(agent) = self.live_usage.pending_limit_agents.pop_first()
            {
                self.refresh_live_plan_limits(Some(&agent), cx);
            }
            if self.page == Page::Usage {
                if self.live_usage.dirty && self.live_usage.in_flight.is_none() {
                    self.ensure_live_usage_loaded(cx);
                }
                if self.live_usage.external_dirty && self.live_usage.external_in_flight.is_none() {
                    self.load_live_external_quotas(cx);
                }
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
    aggregate_rows(&summary.days, starts, 0, agent_filter)
}

fn aggregate_rows(
    rows: &[DayUsage],
    starts: &[i64],
    offset: usize,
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
    for row in rows {
        if let Some(flt) = agent_filter
            && row.agent_id != flt
        {
            continue;
        }
        let Some(slot) = row.day.checked_sub(offset).and_then(|i| days.get_mut(i)) else {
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
}

pub(crate) fn compute_figures(days: &[DayAggregate], from: i64, to: i64) -> FiguresSummary {
    let mut parts = TokenParts::default();
    let mut total_tokens = 0.0;
    let mut days_in_range = 0;
    let mut active_days = 0;
    for day in days {
        if day.day_ms < from || day.day_ms >= to {
            continue;
        }
        days_in_range += 1;
        if day.total_tokens <= 0.0 {
            parts.unknown_requests = parts
                .unknown_requests
                .saturating_add(day.parts.unknown_requests);
            continue;
        }
        active_days += 1;
        total_tokens += day.total_tokens;
        parts.add_assign(&day.parts);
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
    }
}

/// Hourly figures for Today up to the end of the current local hour.
pub(crate) fn compute_hourly_figures_so_far(
    snapshot: &UsageSnapshot,
    agent_filter: Option<&str>,
    now_ms: i64,
) -> Option<FiguresSummary> {
    let hour_starts = snapshot.hour_starts.as_ref()?;
    let hours_summary = snapshot.hours_summary.as_ref()?;
    if hour_starts.len() < 2 {
        return None;
    }
    let begun = hour_starts
        .iter()
        .skip(1)
        .copied()
        .find(|&s| s > now_ms)
        .unwrap_or_else(|| *hour_starts.last().unwrap());
    let hours = aggregate_days(hours_summary, hour_starts, agent_filter);
    Some(compute_figures(&hours, hour_starts[0], begun))
}

#[derive(Clone, Debug)]
pub(crate) struct TrendBucket {
    pub(crate) from_ms: i64,
    pub(crate) to_ms: i64,
    pub(crate) label: String,
    pub(crate) total: f64,
    pub(crate) by_agent: BTreeMap<String, f64>,
    /// A Saturday or Sunday in a chart of days, shaded behind its bar.
    pub(crate) weekend: bool,
    /// An hour later today that has not begun yet.
    pub(crate) future: bool,
    /// For Today, this local hour's daily average over the clock span (30 days).
    pub(crate) hour_avg: Option<f64>,
}

pub(crate) fn compute_trend(
    snapshot: &UsageSnapshot,
    days: &[DayAggregate],
    agent_filter: Option<&str>,
    metric: LiveMetric,
    scope: LiveScope,
    now_ms: i64,
) -> (TrendUnit, Vec<TrendBucket>, f64) {
    if let (Some(hour_starts), Some(hours_summary)) =
        (&snapshot.hour_starts, &snapshot.hours_summary)
    {
        let hour_aggs = aggregate_days(hours_summary, hour_starts, agent_filter);
        let begun = hour_starts
            .iter()
            .skip(1)
            .copied()
            .find(|&s| s > now_ms)
            .unwrap_or_else(|| *hour_starts.last().unwrap_or(&snapshot.range_to));
        let tod = compute_time_of_day(&snapshot.summary, agent_filter, metric, scope);
        let span_days = snapshot.clock_days().max(1) as f64;
        let mut buckets = Vec::with_capacity(hour_aggs.len());
        for (i, h) in hour_aggs.iter().enumerate() {
            let total = h.parts.metric_value(metric, scope).unwrap_or(0.0);
            let mut by_agent = BTreeMap::new();
            for (agent_id, parts) in &h.by_agent {
                let v = parts.metric_value(metric, scope).unwrap_or(0.0);
                if v > 0.0 {
                    by_agent.insert(agent_id.clone(), v);
                }
            }
            let hour = local_datetime(h.day_ms).hour() as usize;
            let to_ms = hour_starts
                .get(i + 1)
                .copied()
                .unwrap_or(h.day_ms + HOUR_MS);
            buckets.push(TrendBucket {
                from_ms: h.day_ms,
                to_ms,
                label: format_local_hour(h.day_ms, false),
                total,
                by_agent,
                weekend: false,
                future: h.day_ms >= begun,
                hour_avg: Some(tod.hours[hour.min(23)] / span_days),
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
                    from_ms: day.day_ms,
                    to_ms: day.day_ms + DAY_MS,
                    label,
                    total: 0.0,
                    by_agent: BTreeMap::new(),
                    weekend: unit == TrendUnit::Day && local_weekday_mon0(day.day_ms) >= 5,
                    future: false,
                    hour_avg: None,
                },
            ));
        }
        let entry = &mut buckets.last_mut().unwrap().1;
        entry.to_ms = day.day_ms + DAY_MS;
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
        if !b.future && b.total > 0.0 {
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
    /// Third column: cost when metric is Tokens/Requests, tokens when metric is Cost.
    pub(crate) side_value: Option<f64>,
    pub(crate) share: f64,
    pub(crate) priced: bool,
    pub(crate) drillable: bool,
    pub(crate) in_rest: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct BreakdownData {
    pub(crate) donut_slices: Vec<BreakdownSlice>,
    pub(crate) all_slices: Vec<BreakdownSlice>,
    pub(crate) total_count: usize,
    pub(crate) total_value: f64,
    pub(crate) can_expand: bool,
}

pub(crate) fn compute_breakdown(
    snapshot: &UsageSnapshot,
    figures: &FiguresSummary,
    dim: LiveBreakdownDim,
    agent_filter: Option<&str>,
    metric: LiveMetric,
    scope: LiveScope,
    t: Theme,
) -> BreakdownData {
    let empty = BreakdownData {
        donut_slices: Vec::new(),
        all_slices: Vec::new(),
        total_count: 0,
        total_value: 0.0,
        can_expand: false,
    };
    if dim == LiveBreakdownDim::TokenType {
        if metric == LiveMetric::Requests {
            return empty;
        }
        let p = &figures.parts;
        let total = p.total_tokens();
        if total <= 0.0 {
            return empty;
        }
        let mut items = vec![
            ("cacheRead", t.tr("Cache read", "缓存读取"), p.cache_read),
            ("cacheWrite", t.tr("Cache write", "缓存写入"), p.cache_write),
            ("input", t.tr("Input", "输入"), p.input),
            ("output", t.tr("Output", "输出"), p.output),
        ];
        if p.reasoning > 0.0 {
            items.push(("reasoning", t.tr("Reasoning", "推理"), p.reasoning));
        }
        let slices: Vec<BreakdownSlice> = items
            .into_iter()
            .filter(|(_, _, v)| *v > 0.0)
            .map(|(key, label, v)| BreakdownSlice {
                key: key.into(),
                label: label.into(),
                value: v,
                side_value: None,
                share: (v / total).clamp(0.0, 1.0),
                priced: true,
                drillable: false,
                in_rest: false,
            })
            .collect();
        let total_count = slices.len();
        return BreakdownData {
            donut_slices: slices.clone(),
            all_slices: slices,
            total_count,
            total_value: total,
            can_expand: false,
        };
    }

    struct Acc {
        label: String,
        tokens: f64,
        cost: Option<f64>,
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
                cost: None,
                value: if metric == LiveMetric::Cost {
                    None
                } else {
                    Some(0.0)
                },
            });
            entry.tokens += tok;
            if let Some(c) = parts.cost {
                entry.cost = Some(entry.cost.unwrap_or(0.0) + c);
            }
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
        return empty;
    }

    let fold = ranked.len() > BREAKDOWN_FOLD_ROWS + 1;
    let take_n = if fold {
        BREAKDOWN_FOLD_ROWS
    } else {
        ranked.len()
    };

    let make_slice = |key: &String, acc: &Acc, in_rest: bool| -> BreakdownSlice {
        let priced = metric != LiveMetric::Cost || acc.value.is_some();
        let val = if metric == LiveMetric::Cost {
            acc.value.unwrap_or(0.0)
        } else {
            acc.value.unwrap_or(acc.tokens)
        };
        let side_value = if metric == LiveMetric::Cost {
            Some(acc.tokens)
        } else {
            acc.cost
        };
        let share_num = if sum_base > 0.0 { val } else { acc.tokens };
        BreakdownSlice {
            key: key.clone(),
            label: acc.label.clone(),
            value: val,
            side_value,
            share: (share_num / denom).clamp(0.0, 1.0),
            priced,
            drillable: true,
            in_rest,
        }
    };

    let all_slices: Vec<BreakdownSlice> = ranked
        .iter()
        .enumerate()
        .map(|(i, (key, acc))| make_slice(key, acc, fold && i >= take_n))
        .collect();
    let mut donut_slices: Vec<BreakdownSlice> = all_slices.iter().take(take_n).cloned().collect();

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
        let rest_side = if metric == LiveMetric::Cost {
            Some(rest_tokens)
        } else {
            let priced_costs: Vec<f64> = rest.iter().filter_map(|(_, a)| a.cost).collect();
            (!priced_costs.is_empty()).then(|| priced_costs.into_iter().sum())
        };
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
        donut_slices.push(BreakdownSlice {
            key: "__rest__".into(),
            label,
            value: rest_val,
            side_value: rest_side,
            share: (share_num / denom).clamp(0.0, 1.0),
            priced: rest_priced,
            drillable: false,
            in_rest: true,
        });
    }

    BreakdownData {
        donut_slices,
        all_slices,
        total_count: ranked.len(),
        total_value: sum_base,
        can_expand: fold,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HeatmapCell {
    pub(crate) day_ms: i64,
    pub(crate) value: f64,
    pub(crate) tokens: f64,
    pub(crate) requests: u64,
    pub(crate) cost: Option<f64>,
    pub(crate) level: u8,
    pub(crate) in_range: bool,
    pub(crate) future: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct HeatmapData {
    pub(crate) columns: Vec<Vec<Option<HeatmapCell>>>,
    pub(crate) active_days: usize,
    pub(crate) total_days: usize,
    pub(crate) current_streak: usize,
    pub(crate) longest_streak: usize,
    pub(crate) longest_streak_range: Option<(i64, i64)>,
    pub(crate) has_out_of_range: bool,
    pub(crate) total_value: f64,
    pub(crate) weekday_totals: [f64; 7],
}

pub(crate) fn compute_heatmap(
    snapshot: &UsageSnapshot,
    days: &[DayAggregate],
    max_weeks: usize,
    metric: LiveMetric,
    scope: LiveScope,
) -> HeatmapData {
    // A fixed grid of `max_weeks` Monday-first weeks ending with this week, as on the web page;
    // days without a record are empty cells, days after today are placeholders.
    let by_date: BTreeMap<time::Date, &DayAggregate> = days
        .iter()
        .map(|d| (local_datetime(d.day_ms).date(), d))
        .collect();
    let today = local_datetime(snapshot.today).date();
    let back = i64::from(today.weekday().number_days_from_monday()) + (max_weeks as i64 - 1) * 7;
    let first = today - time::Duration::days(back);

    let mut values_for_q: Vec<f64> = Vec::new();
    for w in 0..max_weeks {
        for d in 0..7 {
            let date = first + time::Duration::days((w * 7 + d) as i64);
            if date > today {
                continue;
            }
            if let Some(rec) = by_date.get(&date) {
                let v = rec.parts.metric_value(metric, scope).unwrap_or(0.0);
                if v > 0.0 {
                    values_for_q.push(v);
                }
            }
        }
    }
    values_for_q.sort_by(|a, b| a.total_cmp(b));
    let q = |p: f64| -> f64 {
        if values_for_q.is_empty() {
            0.0
        } else {
            let idx =
                ((values_for_q.len() as f64 * p).floor() as usize).min(values_for_q.len() - 1);
            values_for_q[idx]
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

    let mut columns: Vec<Vec<Option<HeatmapCell>>> = Vec::with_capacity(max_weeks);
    let mut active_days = 0usize;
    let mut total_days = 0usize;
    let mut longest_streak = 0usize;
    let mut longest_streak_range: Option<(i64, i64)> = None;
    let mut run = 0usize;
    let mut run_start = 0i64;
    let mut past_tokens: Vec<f64> = Vec::new();
    let mut has_out_of_range = false;
    let mut total_value = 0.0_f64;
    let mut weekday_totals = [0.0_f64; 7];
    for w in 0..max_weeks {
        let mut column = Vec::with_capacity(7);
        for (d, wd_total) in weekday_totals.iter_mut().enumerate() {
            let date = first + time::Duration::days((w * 7 + d) as i64);
            let rec = by_date.get(&date);
            // Prefer the host's own day starts so range and today checks match its boundaries.
            let day_ms = match rec {
                Some(r) => r.day_ms,
                None if date == today => snapshot.today,
                None => local_midnight_ms(date),
            };
            let tokens = rec.map_or(0.0, |r| r.total_tokens);
            let value = rec
                .and_then(|r| r.parts.metric_value(metric, scope))
                .unwrap_or(0.0);
            let in_range = day_ms >= snapshot.range_from && day_ms < snapshot.range_to;
            let future = date > today;
            if !future {
                total_days += 1;
                past_tokens.push(tokens);
                total_value += value;
                *wd_total += value;
                if value > 0.0 && !in_range {
                    has_out_of_range = true;
                }
                if tokens > 0.0 {
                    active_days += 1;
                    if run == 0 {
                        run_start = day_ms;
                    }
                    run += 1;
                    if run > longest_streak {
                        longest_streak = run;
                        longest_streak_range = Some((run_start, day_ms));
                    }
                } else {
                    run = 0;
                }
            }
            column.push(Some(HeatmapCell {
                day_ms,
                value,
                tokens,
                requests: rec.map_or(0, |r| {
                    if scope == LiveScope::Kettu {
                        r.parts.turns
                    } else {
                        r.parts.requests
                    }
                }),
                cost: rec.and_then(|r| r.parts.cost),
                level: level_of(value),
                in_range,
                future,
            }));
        }
        columns.push(column);
    }
    // Today without usage yet does not break the streak.
    let mut tail = past_tokens.len();
    if tail > 0 && past_tokens[tail - 1] <= 0.0 {
        tail -= 1;
    }
    let mut current_streak = 0usize;
    while tail > 0 && past_tokens[tail - 1] > 0.0 {
        current_streak += 1;
        tail -= 1;
    }

    HeatmapData {
        columns,
        active_days,
        total_days,
        current_streak,
        longest_streak,
        longest_streak_range,
        has_out_of_range,
        total_value,
        weekday_totals,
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
    let dt = local_datetime(ms).date();
    i64::from(dt.to_julian_day()) - i64::from(dt.weekday().number_days_from_monday())
}

pub(crate) fn format_tokens_unit(value: f64, zh: bool, unit: TokenUnit) -> String {
    crate::composer::format_live_tokens(value.round().max(0.0) as u64, zh, unit)
}

pub(crate) fn format_local_month_day(ms: i64, t: Theme) -> String {
    let dt = local_datetime(ms);
    let m = dt.month() as u8;
    let d = dt.day();
    if t.zh {
        format!("{m}月{d}日")
    } else {
        const EN: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        format!("{} {d}", EN[usize::from(m.clamp(1, 12) - 1)])
    }
}

pub(crate) fn format_usage_day(ms: i64, today: i64, t: Theme) -> String {
    let date = local_datetime(ms);
    let weekday = crate::catalog::data::weekday_short(date.weekday().number_days_from_sunday(), t);
    let day = format_local_month_day(ms, t);
    let year = date.year();
    match (t.zh, year == local_datetime(today).year()) {
        (true, true) => format!("{day}{weekday}"),
        (true, false) => format!("{year}年{day}{weekday}"),
        (false, true) => format!("{weekday}, {day}"),
        (false, false) => format!("{weekday}, {day}, {year}"),
    }
}

pub(crate) fn local_utc_offset_label(ms: i64) -> String {
    let offset = local_datetime(ms).offset();
    let total_min = offset.whole_minutes();
    if total_min == 0 {
        return "UTC".into();
    }
    let sign = if total_min > 0 { '+' } else { '-' };
    let abs = total_min.abs();
    let h = abs / 60;
    let m = abs % 60;
    if m == 0 {
        format!("GMT{sign}{h}")
    } else {
        format!("GMT{sign}{h}:{m:02}")
    }
}

pub(crate) fn format_relative_ago(at_ms: i64, now_ms: i64, t: Theme) -> String {
    let diff = now_ms.saturating_sub(at_ms);
    if diff < MINUTE_MS {
        return t.tr("just now", "刚刚").into();
    }
    let mins = diff / MINUTE_MS;
    if mins < 60 {
        return if t.zh {
            format!("{mins} 分钟前")
        } else {
            format!("{mins}m ago")
        };
    }
    let hours = mins / 60;
    if hours < 24 {
        return if t.zh {
            format!("{hours} 小时前")
        } else {
            format!("{hours}h ago")
        };
    }
    let days = hours / 24;
    if t.zh {
        format!("{days} 天前")
    } else {
        format!("{days}d ago")
    }
}

pub(crate) fn format_reset_short(resets_at_ms: i64, now_ms: i64, t: Theme) -> String {
    let left = resets_at_ms.saturating_sub(now_ms);
    if left <= 0 {
        return t.tr("now", "现在").into();
    }
    let mins = (left / MINUTE_MS).max(1);
    let hours = mins / 60;
    let days = hours / 24;
    if t.zh {
        match (days, hours % 24, mins % 60) {
            (0, 0, m) => format!("{m}分"),
            (0, h, 0) => format!("{h}小时"),
            (0, h, m) => format!("{h}小时{m}分"),
            (d, 0, _) => format!("{d}天"),
            (d, h, _) => format!("{d}天{h}小时"),
        }
    } else {
        match (days, hours % 24, mins % 60) {
            (0, 0, m) => format!("{m}m"),
            (0, h, 0) => format!("{h}h"),
            (0, h, m) => format!("{h}h {m}m"),
            (d, 0, _) => format!("{d}d"),
            (d, h, _) => format!("{d}d {h}h"),
        }
    }
}

pub(crate) fn window_length_ms(window: &str) -> Option<i64> {
    if window == "five_hour" || window == "rolling" || window.starts_with("five_hour_") {
        return Some(5 * HOUR_MS);
    }
    if window == "seven_day" || window == "weekly" || window.starts_with("seven_day_") {
        return Some(7 * DAY_MS);
    }
    if window == "monthly" {
        return Some(30 * DAY_MS);
    }
    if window == "annual" {
        return Some(365 * DAY_MS);
    }
    let (num_s, unit) = window.split_once('_')?;
    let n: i64 = num_s.parse().ok()?;
    match unit {
        "minute" => Some(n * MINUTE_MS),
        "hour" => Some(n * HOUR_MS),
        "day" => Some(n * DAY_MS),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WindowPace {
    /// Share of the window elapsed, 0.0..=1.0.
    pub(crate) passed: f32,
    /// Projected exhaustion timestamp if burning faster than the window, before resets_at.
    pub(crate) out_at: Option<i64>,
}

pub(crate) fn compute_window_pace(limit: &PlanLimit, now_ms: i64) -> Option<WindowPace> {
    if limit.amount.is_some() {
        return None;
    }
    let used = limit.used_percent?;
    let resets_at = limit.resets_at?;
    if resets_at <= now_ms {
        return None;
    }
    let length = window_length_ms(&limit.window)? as f64;
    let left = (resets_at - now_ms) as f64;
    let elapsed = length - left.min(length);
    let passed = (elapsed / length).clamp(0.0, 1.0);
    if passed < PACE_FROM {
        return Some(WindowPace {
            passed: passed as f32,
            out_at: None,
        });
    }
    let used_clamped = used.clamp(0.0, 100.0);
    let projected = used_clamped / passed;
    let out_at = if used_clamped > 0.0 && used_clamped < 100.0 && projected > 100.0 {
        let eta = now_ms + (((100.0 - used_clamped) / used_clamped) * elapsed).round() as i64;
        (eta < resets_at).then_some(eta)
    } else {
        None
    };
    Some(WindowPace {
        passed: passed as f32,
        out_at,
    })
}

#[derive(Clone, Debug)]
pub(crate) struct ResetAheadEntry<'a> {
    pub(crate) card: &'a PlanCard,
    pub(crate) limit: &'a PlanLimit,
    pub(crate) at_ms: i64,
}

pub(crate) fn compute_resets_ahead<'a>(
    cards: &[&'a PlanCard],
    now_ms: i64,
) -> Vec<ResetAheadEntry<'a>> {
    let mut entries: Vec<ResetAheadEntry<'a>> = cards
        .iter()
        .flat_map(|card| {
            card.limits.iter().filter_map(move |lim| {
                let at = lim.resets_at?;
                if at > now_ms && at <= now_ms + RESETS_AHEAD_MS {
                    Some(ResetAheadEntry {
                        card,
                        limit: lim,
                        at_ms: at,
                    })
                } else {
                    None
                }
            })
        })
        .collect();
    entries.sort_by_key(|e| e.at_ms);
    entries.truncate(RESETS_AHEAD_MAX);
    entries
}

#[derive(Clone, Copy)]
struct CardRiskMetrics {
    tier: u8,
    uncovered_reached: usize,
    covered_reached: usize,
    earliest_out_at: i64,
    max_percent_bps: i64,
    soonest_reset_at: i64,
}

fn card_risk_metrics(card: &PlanCard, now_ms: i64) -> CardRiskMetrics {
    let mut uncovered_reached = 0usize;
    let mut covered_reached = 0usize;
    let mut earliest_out_at = i64::MAX;
    let mut max_percent = -1.0_f64;
    let mut soonest_reset_at = i64::MAX;

    for lim in &card.limits {
        let expired = lim.resets_at.is_some_and(|r| r <= now_ms);
        let pct = if expired {
            0.0
        } else {
            lim.used_percent.unwrap_or(0.0).clamp(0.0, 100.0)
        };
        let reached = !expired && (lim.state == "reached" || pct.round() >= 100.0);
        if reached {
            if lim.extra_usage {
                covered_reached += 1;
            } else {
                uncovered_reached += 1;
            }
        }
        if !reached
            && let Some(out_at) = compute_window_pace(lim, now_ms).and_then(|p| p.out_at)
            && out_at < earliest_out_at
        {
            earliest_out_at = out_at;
        }
        if pct > max_percent {
            max_percent = pct;
        }
        if let Some(r) = lim.resets_at.filter(|r| *r > now_ms)
            && r < soonest_reset_at
        {
            soonest_reset_at = r;
        }
    }

    let tier = if uncovered_reached > 0 {
        0
    } else if covered_reached > 0 {
        1
    } else if earliest_out_at < i64::MAX {
        2
    } else if !card.limits.is_empty() {
        3
    } else {
        4
    };

    CardRiskMetrics {
        tier,
        uncovered_reached,
        covered_reached,
        earliest_out_at,
        max_percent_bps: (max_percent * 100.0).round() as i64,
        soonest_reset_at,
    }
}

fn compare_cards_by_risk(
    a: (&PlanCard, CardRiskMetrics, usize),
    b: (&PlanCard, CardRiskMetrics, usize),
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (ca, ra, ia) = a;
    let (cb, rb, ib) = b;
    let name_cmp = || {
        ca.name
            .to_lowercase()
            .cmp(&cb.name.to_lowercase())
            .then_with(|| ia.cmp(&ib))
    };
    match ra.tier.cmp(&rb.tier) {
        Ordering::Equal => match ra.tier {
            0 => rb
                .uncovered_reached
                .cmp(&ra.uncovered_reached)
                .then_with(|| rb.covered_reached.cmp(&ra.covered_reached))
                .then_with(|| rb.max_percent_bps.cmp(&ra.max_percent_bps))
                .then_with(name_cmp),
            1 => rb
                .covered_reached
                .cmp(&ra.covered_reached)
                .then_with(|| ra.earliest_out_at.cmp(&rb.earliest_out_at))
                .then_with(|| rb.max_percent_bps.cmp(&ra.max_percent_bps))
                .then_with(name_cmp),
            2 => ra
                .earliest_out_at
                .cmp(&rb.earliest_out_at)
                .then_with(|| rb.max_percent_bps.cmp(&ra.max_percent_bps))
                .then_with(name_cmp),
            3 => rb
                .max_percent_bps
                .cmp(&ra.max_percent_bps)
                .then_with(|| ra.soonest_reset_at.cmp(&rb.soonest_reset_at))
                .then_with(name_cmp),
            _ => name_cmp(),
        },
        other => other,
    }
}

/// Sorts plan-quota cards identically to upstream `@shared/plan-quota::sortQuotaCards`.
pub(crate) fn sort_plan_cards<'a>(
    cards: &[&'a PlanCard],
    mode: QuotaSortMode,
    now_ms: i64,
    custom_order: &[String],
) -> Vec<&'a PlanCard> {
    let mut entries: Vec<(&'a PlanCard, CardRiskMetrics, usize)> = cards
        .iter()
        .enumerate()
        .map(|(idx, &card)| (card, card_risk_metrics(card, now_ms), idx))
        .collect();

    match mode {
        QuotaSortMode::Risk => {
            entries.sort_by(|&a, &b| compare_cards_by_risk(a, b));
        }
        QuotaSortMode::Reset => {
            entries.sort_by(|&a, &b| {
                a.1.soonest_reset_at
                    .cmp(&b.1.soonest_reset_at)
                    .then_with(|| compare_cards_by_risk(a, b))
            });
        }
        QuotaSortMode::Name => {
            entries.sort_by(|&(ca, _, ia), &(cb, _, ib)| {
                ca.name
                    .to_lowercase()
                    .cmp(&cb.name.to_lowercase())
                    .then_with(|| {
                        ca.tier
                            .as_deref()
                            .unwrap_or("")
                            .to_lowercase()
                            .cmp(&cb.tier.as_deref().unwrap_or("").to_lowercase())
                    })
                    .then_with(|| ca.card_key().cmp(cb.card_key()))
                    .then_with(|| ia.cmp(&ib))
            });
        }
        QuotaSortMode::Custom => {
            let pos: BTreeMap<&str, usize> = custom_order
                .iter()
                .enumerate()
                .map(|(i, k)| (k.as_str(), i))
                .collect();
            entries.sort_by(
                |&a, &b| match (pos.get(a.0.card_key()), pos.get(b.0.card_key())) {
                    (Some(pa), Some(pb)) => pa.cmp(pb),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => compare_cards_by_risk(a, b),
                },
            );
        }
    }

    entries.into_iter().map(|(card, _, _)| card).collect()
}

/// Moves `visible_keys[from]` to `to` while preserving hidden/offline keys in `current_order`.
pub(crate) fn reorder_card_keys(
    visible_keys: &[String],
    current_order: &[String],
    from: usize,
    to: usize,
) -> Vec<String> {
    if from >= visible_keys.len() || to >= visible_keys.len() || from == to {
        return current_order.to_vec();
    }
    let mut moved = visible_keys.to_vec();
    let item = moved.remove(from);
    moved.insert(to, item);

    let visible_set: BTreeSet<&str> = moved.iter().map(String::as_str).collect();
    let mut next: Vec<String> = Vec::with_capacity(moved.len() + current_order.len());
    let mut placed_visible = 0usize;
    for key in current_order {
        if visible_set.contains(key.as_str()) {
            if let Some(k) = moved.get(placed_visible) {
                next.push(k.clone());
                placed_visible += 1;
            }
        } else if !next.contains(key) {
            next.push(key.clone());
        }
    }
    while let Some(k) = moved.get(placed_visible) {
        if !next.contains(k) {
            next.push(k.clone());
        }
        placed_visible += 1;
    }
    next
}

pub(crate) fn local_day_start_ms(year: i32, month: u8, day: u8) -> Option<i64> {
    let m = time::Month::try_from(month).ok()?;
    let date = time::Date::from_calendar_date(year, m, day).ok()?;
    Some(local_midnight_ms(date))
}

pub(crate) fn local_add_days_ms(day_ms: i64, delta_days: i64) -> i64 {
    let date = local_datetime(day_ms).date();
    let shifted = date + time::Duration::days(delta_days);
    local_midnight_ms(shifted)
}

/// Returns `(first_weekday_mon0, days_in_month)` for a calendar year and month (1..=12).
pub(crate) fn calendar_month_days(year: i32, month: u8) -> (usize, u8) {
    let Ok(m) = time::Month::try_from(month) else {
        return (0, 30);
    };
    let Ok(first) = time::Date::from_calendar_date(year, m, 1) else {
        return (0, 30);
    };
    let lead = first.weekday().number_days_from_monday() as usize;
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    };
    (lead, days)
}

pub(crate) fn shift_year_month(year: i32, month: u8, delta_months: i32) -> (i32, u8) {
    let total = year * 12 + i32::from(month.clamp(1, 12) - 1) + delta_months;
    let next_year = total.div_euclid(12);
    let next_month = (total.rem_euclid(12) + 1) as u8;
    (next_year, next_month)
}

pub(crate) fn format_custom_range_label(from_ms: i64, to_ms_inclusive: i64, t: Theme) -> String {
    let a = format_local_month_day(from_ms, t);
    if from_ms == to_ms_inclusive {
        return a;
    }
    let b = format_local_month_day(to_ms_inclusive, t);
    format!("{a} – {b}")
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

pub(crate) fn format_local_short_day(ms: i64) -> String {
    let dt = local_datetime(ms);
    format!("{:02}/{:02}", dt.month() as u8, dt.day())
}

fn format_local_month(ms: i64) -> String {
    let dt = local_datetime(ms);
    format!("{:04}-{:02}", dt.year(), dt.month() as u8)
}

pub(crate) fn format_local_hour(ms: i64, zh: bool) -> String {
    let hour = local_datetime(ms).hour();
    if zh {
        format!("{hour}时")
    } else {
        format!("{hour:02}h")
    }
}

pub(crate) fn format_count_compact(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{:.1}M", value as f64 / 1_000_000.0)
    } else if value >= 10_000 {
        format!("{:.1}K", value as f64 / 1_000.0)
    } else {
        value.to_string()
    }
}

pub(crate) fn format_cost(cost: f64) -> String {
    if cost > 0.0 && cost < 0.01 {
        "<$0.01".into()
    } else if cost >= 100.0 {
        let whole = format!("{cost:.0}");
        let mut result = String::from("$");
        for (i, ch) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i).is_multiple_of(3) {
                result.push(',');
            }
            result.push(ch);
        }
        result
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

pub(crate) use crate::ui::agents::mark as live_agent_mark;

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
        "log_read_failed" => t.tr(
            "Some logs could not be read. Usage may be incomplete.",
            "部分日志读取失败，用量统计可能不完整。",
        ),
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
    fn overview_uses_the_last_thirty_local_days_even_during_drill_down() {
        let mut snap: UsageSnapshot = serde_json::from_value(sample_snapshot_json()).unwrap();
        snap.starts = (0..=40)
            .map(|day| snap.today + (day - 39) * DAY_MS)
            .collect();
        snap.summary.days[1].day = 39;
        let days = snap.overview_days();
        assert_eq!(days.len(), 30);
        assert_eq!(days[29].day_ms, snap.today);
        assert_eq!(days[29].total_tokens, 7200.);
        assert_eq!(days.iter().map(|d| d.total_tokens).sum::<f64>(), 7200.);
        let mut recent = snap.summary.days[0].clone();
        recent.day = 29;
        snap.recent_days = Some(vec![recent]);
        assert_eq!(snap.overview_days()[29].total_tokens, 3600.);
        assert_eq!(State::default().current_query().range, LiveRange::Today);
        assert_eq!(format_count_compact(2952), "2952");
        assert_eq!(format_cost(10_051.12), "$10,051");
    }

    #[test]
    fn quota_failures_keep_the_previous_reading_until_a_successful_refresh() {
        let mut state = State::default();
        let mut data = sample_snapshot_json();
        state.limits_in_flight = Some((1, 0));
        assert!(state.apply_response(0, 1, Ok(data.clone())));
        state.limits_in_flight = Some((2, 0));
        assert!(state.apply_response(0, 2, Err("request_failed".into())));
        assert!(state.limits_failed && !state.is_refreshing_quotas());
        assert_eq!(state.plan_cards()[0].limits[0].used_percent, Some(22.));
        state.external_in_flight = Some((3, 0));
        assert!(state.apply_response(0, 3, Ok(data.clone())));
        assert!(state.limits_failed);
        data["refreshFailed"] = json!(true);
        state.limits_in_flight = Some((4, 0));
        assert!(state.apply_response(0, 4, Ok(data.clone())));
        assert!(state.limits_failed);
        data["refreshFailed"] = json!(false);
        data["limits"][0]["limits"][0]["usedPercent"] = json!(33.);
        state.limits_in_flight = Some((5, 0));
        assert!(state.apply_response(0, 5, Ok(data)));
        assert!(!state.limits_failed);
        assert_eq!(state.plan_cards()[0].limits[0].used_percent, Some(33.));
    }

    #[test]
    fn stale_tokens_and_mismatched_ids_are_dropped() {
        let mut state = State::default();
        let q = state.current_query();
        state.in_flight = Some(InFlight {
            token: 10,
            id: 2,
            query: q.clone(),
            sync: false,
            keep_quotas: false,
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
            keep_quotas: false,
        });
        assert!(state.apply_response(0, 1, Ok(sample_snapshot_json())));

        assert!(state.can_export());
        state.range = LiveRange::Days30;
        assert!(!state.can_export());
        let q2 = state.current_query();
        state.in_flight = Some(InFlight {
            token: 2,
            id: 0,
            query: q2.clone(),
            sync: false,
            keep_quotas: false,
        });
        assert!(state.apply_response(0, 2, Err("request_failed".into())));
        assert!(state.snapshot.is_some());
        assert_eq!(state.failed_query, Some(q2));
        assert_eq!(state.error.as_deref(), Some("request_failed"));
        assert!(!state.can_export());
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
            keep_quotas: false,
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

        // External quota push event marks external_dirty and response updates external_quotas.
        assert!(state.apply_response(0, 0, Ok(json!({ "event": "externalQuotasChanged" }))));
        assert!(state.external_dirty);

        state.external_in_flight = Some((9, 0));
        assert!(state.apply_response(
            0,
            9,
            Ok(json!({
                "action": "externalQuotas",
                "limits": [],
                "agentNames": {},
                "externalQuotas": {
                    "groups": [{
                        "source": {
                            "sourceKey": "provider:relay-1",
                            "kind": "provider",
                            "providerId": "relay-1",
                            "title": "Relay Gateway",
                            "state": "ready",
                            "readAt": 1_800_000_020_000_i64,
                            "hasError": false
                        },
                        "cards": [{
                            "title": "Team Pool",
                            "brand": "claude",
                            "tier": "Max",
                            "pooledCount": 4,
                            "limits": [{
                                "window": "five_hour",
                                "label": "5-hour",
                                "state": "ok",
                                "usedPercent": 44.0,
                                "resetsAt": 1_800_020_000_000_i64,
                                "observedAt": 1_800_000_020_000_i64
                            }],
                            "balances": [{ "label": "Credit", "amount": 25.5, "currency": "USD" }],
                            "state": "ready",
                            "hasError": false,
                            "activeRoute": true,
                            "provenance": []
                        }],
                        "mergedCount": 1,
                        "hiddenBecauseAllMerged": false
                    }],
                    "hiddenMergedCount": 0,
                    "totalMergedCount": 1
                }
            }))
        ));
        assert!(!state.external_dirty);
        assert!(state.external_in_flight.is_none());
        assert_eq!(state.external_quotas().groups.len(), 1);
        assert_eq!(state.external_quotas().total_merged_count, 1);
        assert_eq!(
            state.external_quotas().groups[0].cards[0].pooled_count,
            Some(4)
        );

        // Persisted quota preferences hydrate on saveQuotaPrefs response.
        state.prefs_in_flight = Some((10, 0));
        assert!(state.apply_response(
            0,
            10,
            Ok(json!({
                "action": "saveQuotaPrefs",
                "quotaPrefs": {
                    "quotaSort": "custom",
                    "cardOrder": ["codex", "claude-code"],
                    "ringSources": ["provider:relay-1"],
                    "collapsedSources": ["provider:quota-ext"]
                }
            }))
        ));
        assert_eq!(state.quota_sort, QuotaSortMode::Custom);
        assert_eq!(
            state.card_order,
            vec!["codex".to_owned(), "claude-code".to_owned()]
        );
        assert!(state.ring_external_sources.contains("provider:relay-1"));
        assert!(
            state
                .collapsed_external_sources
                .contains("provider:quota-ext")
        );

        // Custom range serializes from/to in UsageQuery payload.
        state.range = LiveRange::Custom;
        state.custom_from_ms = Some(1_700_000_000_000);
        state.custom_to_ms = Some(1_700_172_800_000);
        let custom_payload = state.current_query().to_payload(false);
        assert_eq!(custom_payload["range"], json!("custom"));
        assert_eq!(custom_payload["from"], json!(1_700_000_000_000_i64));
        assert_eq!(custom_payload["to"], json!(1_700_172_800_000_i64));
    }

    #[test]
    fn quota_sorting_reordering_and_calendar_helpers_work() {
        let now = 1_800_000_000_000_i64;
        let card_ok = PlanCard {
            id: "alpha".into(),
            agent_id: "alpha".into(),
            harness_id: "claude-code".into(),
            agent_name: Some("Alpha".into()),
            name: "Alpha".into(),
            tier: None,
            limits: vec![PlanLimit {
                window: "five_hour".into(),
                label: "5-hour".into(),
                state: "ok".into(),
                used_percent: Some(20.0),
                resets_at: Some(now + 3 * HOUR_MS),
                observed_at: now,
                ..Default::default()
            }],
            balances: Vec::new(),
        };
        let card_reached = PlanCard {
            id: "zeta".into(),
            agent_id: "zeta".into(),
            harness_id: "codex".into(),
            agent_name: Some("Zeta".into()),
            name: "Zeta".into(),
            tier: None,
            limits: vec![PlanLimit {
                window: "five_hour".into(),
                label: "5-hour".into(),
                state: "reached".into(),
                used_percent: Some(100.0),
                resets_at: Some(now + HOUR_MS),
                observed_at: now,
                ..Default::default()
            }],
            balances: Vec::new(),
        };
        let cards = vec![&card_ok, &card_reached];

        let by_risk = sort_plan_cards(&cards, QuotaSortMode::Risk, now, &[]);
        assert_eq!(by_risk[0].card_key(), "zeta");

        let by_name = sort_plan_cards(&cards, QuotaSortMode::Name, now, &[]);
        assert_eq!(by_name[0].card_key(), "alpha");

        let by_reset = sort_plan_cards(&cards, QuotaSortMode::Reset, now, &[]);
        assert_eq!(by_reset[0].card_key(), "zeta");

        let custom_order = vec!["alpha".to_owned(), "zeta".to_owned()];
        let by_custom = sort_plan_cards(&cards, QuotaSortMode::Custom, now, &custom_order);
        assert_eq!(by_custom[0].card_key(), "alpha");

        let reordered = reorder_card_keys(
            &["alpha".to_owned(), "zeta".to_owned()],
            &["alpha".to_owned(), "hidden".to_owned(), "zeta".to_owned()],
            0,
            1,
        );
        assert_eq!(
            reordered,
            vec!["zeta".to_owned(), "hidden".to_owned(), "alpha".to_owned()]
        );

        assert_eq!(calendar_month_days(2024, 2).1, 29);
        assert_eq!(calendar_month_days(2025, 2).1, 28);
        assert_eq!(shift_year_month(2025, 1, -1), (2024, 12));
        assert_eq!(shift_year_month(2025, 12, 1), (2026, 1));
    }

    #[test]
    fn unknown_requests_survive_without_counting_as_tokens_or_activity() {
        let days = [DayAggregate {
            day_ms: 1,
            total_tokens: 0.0,
            parts: serde_json::from_value(serde_json::json!({"unknownRequests":2})).unwrap(),
            by_agent: BTreeMap::new(),
        }];
        let figures = compute_figures(&days, 0, 2);
        assert_eq!(figures.parts.unknown_requests, 2);
        assert_eq!(figures.parts.requests, 0);
        assert_eq!(figures.active_days, 0);
        assert_eq!(figures.total_tokens, 0.0);
        assert_eq!(figures.parts.cost, None);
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

        let (unit, bars, avg) = compute_trend(
            &snap,
            &days,
            None,
            LiveMetric::Tokens,
            LiveScope::Computer,
            snap.generated_at,
        );
        assert_eq!(unit, TrendUnit::Day);
        assert_eq!(bars.len(), 3);
        assert!((avg - 5_400.0).abs() < 1e-6);

        let bd = compute_breakdown(
            &snap,
            &figs,
            LiveBreakdownDim::Model,
            None,
            LiveMetric::Tokens,
            LiveScope::Computer,
            Theme {
                dark: false,
                zh: false,
                ui: 13.,
                prose: 14.,
                reduce_motion: false,
                reduce_transparency: false,
            },
        );
        assert_eq!(bd.total_count, 2);
        assert_eq!(bd.all_slices.len(), 2);
        assert!((bd.all_slices[0].side_value.unwrap() - 0.30).abs() < 1e-6);

        let heat = compute_heatmap(&snap, &days, 10, LiveMetric::Tokens, LiveScope::Computer);
        assert_eq!(heat.active_days, 2);
        assert_eq!(heat.current_streak, 1);
        assert_eq!(heat.longest_streak, 1);
        assert!(heat.longest_streak_range.is_some());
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

        let cards: Vec<&PlanCard> = snap.limits.iter().collect();
        let ahead = compute_resets_ahead(&cards, snap.today);
        assert_eq!(ahead.len(), 1);
        let pace = compute_window_pace(&snap.limits[0].limits[0], snap.today).unwrap();
        assert!(pace.passed > 0.5 && pace.passed < 0.7);
    }
}
