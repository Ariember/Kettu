//! Pricing catalog, model variant lookup, cost estimation, row deduplication,
//! turn usage aggregation, and ZCode token normalization.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

use napi_derive::napi;
use serde::Deserialize;

use crate::usage_records::common::{NativeUsageRow, canonical_model, normalize_model};

const PRICES_JSON: &str = include_str!("../../../../src/agent-host/usage/prices.json");

/// Harnesses whose reported output excludes reasoning tokens (so totals add them).
const REASONING_APART: &[&str] = &["opencode"];

/// Longest-first variant suffixes stripped during model price lookup.
const EFFORT_VARIANT_SUFFIXES: &[&str] = &[
    "extra-high",
    "persistent",
    "thinking",
    "minimal",
    "medium",
    "tiered",
    "x-high",
    "xhigh",
    "high",
    "none",
    "low",
    "max",
    "off",
];

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PriceEntry {
    pub(crate) input: f64,
    pub(crate) output: f64,
    #[serde(rename = "cacheRead")]
    pub(crate) cache_read: f64,
    #[serde(rename = "cacheWrite")]
    pub(crate) cache_write: f64,
    #[serde(rename = "cacheWrite1h", default)]
    pub(crate) cache_write_1h: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct PriceCatalog {
    #[serde(rename = "asOf")]
    pub(crate) as_of: String,
    pub(crate) models: HashMap<String, PriceEntry>,
}

static PRICE_CATALOG: OnceLock<PriceCatalog> = OnceLock::new();

pub(crate) fn price_catalog() -> &'static PriceCatalog {
    PRICE_CATALOG.get_or_init(|| {
        serde_json::from_str::<PriceCatalog>(PRICES_JSON)
            .expect("embedded src/agent-host/usage/prices.json must be valid JSON")
    })
}

pub(crate) fn harness_of(agent_id: &str) -> &str {
    agent_id.split('~').next().unwrap_or(agent_id)
}

/// Returns whether a model identifier is an unresolved Antigravity placeholder enum
/// (`^model_placeholder_[a-z0-9_]+$`, ASCII case-insensitive).
pub(crate) fn is_agy_placeholder_model(model: &str) -> bool {
    let trimmed = model.trim();
    let bytes = trimmed.as_bytes();
    let prefix = b"model_placeholder_";
    if bytes.len() <= prefix.len() {
        return false;
    }
    if !bytes[..prefix.len()].eq_ignore_ascii_case(prefix) {
        return false;
    }
    bytes[prefix.len()..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

/// Static fallback mapping for historical `MODEL_PLACEHOLDER_*` identifiers, used during
/// usage.db migrations, ACP metadata and conversation scans.
pub(crate) fn resolve_static_agy_placeholder(model: &str) -> Option<&'static str> {
    match model.trim().to_ascii_uppercase().as_str() {
        "MODEL_PLACEHOLDER_M532"
        | "MODEL_PLACEHOLDER_M534"
        | "MODEL_PLACEHOLDER_M535"
        | "MODEL_PLACEHOLDER_M537" => Some("gemini-4-neon"),
        "MODEL_PLACEHOLDER_M525" | "MODEL_PLACEHOLDER_M528" | "MODEL_PLACEHOLDER_M530" => {
            Some("gemini-4-hydrogen")
        }
        "MODEL_PLACEHOLDER_M427" => Some("gemini-4-carbon"),
        "MODEL_PLACEHOLDER_M417"
        | "MODEL_PLACEHOLDER_M418"
        | "MODEL_PLACEHOLDER_M419"
        | "MODEL_PLACEHOLDER_M681" => Some("gemini-4-argon"),
        "MODEL_PLACEHOLDER_M318" | "MODEL_PLACEHOLDER_M320" | "MODEL_PLACEHOLDER_M322" => {
            Some("gemini-3.8-flash")
        }
        "MODEL_PLACEHOLDER_M406" => Some("claude-opus-5-5-max"),
        "MODEL_PLACEHOLDER_M402" => Some("claude-opus-5-5-high"),
        "MODEL_PLACEHOLDER_M401" => Some("claude-opus-5-5-medium"),
        "MODEL_PLACEHOLDER_M400" => Some("claude-opus-5-5-low"),
        "MODEL_PLACEHOLDER_M368" => Some("claude-opus-5-5"),
        "MODEL_PLACEHOLDER_M407" => Some("claude-sonnet-5-5-max"),
        "MODEL_PLACEHOLDER_M405" => Some("claude-sonnet-5-5-high"),
        "MODEL_PLACEHOLDER_M404" => Some("claude-sonnet-5-5-medium"),
        "MODEL_PLACEHOLDER_M403" => Some("claude-sonnet-5-5-low"),
        "MODEL_PLACEHOLDER_M26" => Some("claude-opus-4-6-thinking"),
        "MODEL_PLACEHOLDER_M35" => Some("claude-sonnet-4-6"),
        "MODEL_PLACEHOLDER_M12" => Some("claude-opus-4-5-thinking"),
        "MODEL_PLACEHOLDER_M11" => Some("claude-opus-4-5"),
        "MODEL_PLACEHOLDER_M37" | "MODEL_PLACEHOLDER_M36" => Some("gemini-3.1-pro"),
        "MODEL_PLACEHOLDER_M50" => Some("gemini-3.1-flash-lite"),
        "MODEL_PLACEHOLDER_M47" | "MODEL_PLACEHOLDER_M18" => Some("gemini-3-flash"),
        "MODEL_GOOGLE_GEMINI_2_5_PRO" => Some("gemini-2.5-pro"),
        "MODEL_GOOGLE_GEMINI_2_5_FLASH" | "MODEL_GOOGLE_GEMINI_2_5_FLASH_THINKING" => {
            Some("gemini-2.5-flash")
        }
        "MODEL_GOOGLE_GEMINI_2_5_FLASH_LITE" => Some("gemini-2.5-flash-lite"),
        "MODEL_OPENAI_GPT_OSS_120B_MEDIUM" => Some("gpt-oss-120b-medium"),
        _ => None,
    }
}

fn swap_digit_sep(input: &str, from: u8, to: u8) -> Option<String> {
    let bytes = input.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    let mut changed = false;
    let mut out = bytes.to_vec();
    for i in 1..bytes.len() - 1 {
        if bytes[i] == from && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            out[i] = to;
            changed = true;
        }
    }
    if changed {
        String::from_utf8(out).ok()
    } else {
        None
    }
}

fn lookup_price(candidate: &str) -> Option<&'static PriceEntry> {
    if candidate.is_empty() {
        return None;
    }
    let models = &price_catalog().models;
    if let Some(exact) = models.get(candidate) {
        return Some(exact);
    }
    if let Some(dotted) = swap_digit_sep(candidate, b'-', b'.')
        && let Some(price) = models.get(&dotted)
    {
        return Some(price);
    }
    if let Some(dashed) = swap_digit_sep(candidate, b'.', b'-')
        && let Some(price) = models.get(&dashed)
    {
        return Some(price);
    }
    None
}

fn strip_one_trailing_variant(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    // 1. `[-:](extra-high|...|off)$` (longest suffixes checked first).
    for suffix in EFFORT_VARIANT_SUFFIXES {
        let sb = suffix.as_bytes();
        if bytes.len() > sb.len() && bytes[bytes.len() - sb.len()..].eq(sb) {
            let sep = bytes[bytes.len() - sb.len() - 1];
            if sep == b'-' || sep == b':' {
                return Some(&s[..bytes.len() - sb.len() - 1]);
            }
        }
    }
    // 2. `-\d{4}-\d{2}-\d{2}$`
    if bytes.len() >= 11
        && bytes[bytes.len() - 11] == b'-'
        && bytes[bytes.len() - 10..bytes.len() - 6]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 6] == b'-'
        && bytes[bytes.len() - 5..bytes.len() - 3]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        return Some(&s[..bytes.len() - 11]);
    }
    // 3. `-\d{8}$`
    if bytes.len() >= 9
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        return Some(&s[..bytes.len() - 9]);
    }
    // 4. `-[a-z]$`
    if bytes.len() >= 2
        && bytes[bytes.len() - 2] == b'-'
        && bytes[bytes.len() - 1].is_ascii_lowercase()
    {
        return Some(&s[..bytes.len() - 2]);
    }
    None
}

pub(crate) fn price_for(model: &str) -> Option<&'static PriceEntry> {
    if model.is_empty() {
        return None;
    }
    if let Some(exact) = price_catalog().models.get(model) {
        return Some(exact);
    }
    let normalized = normalize_model(Some(model));
    if let Some(direct) = lookup_price(&normalized) {
        return Some(direct);
    }
    let mut base = normalized.as_str();
    for _ in 0..4 {
        let Some(next) = strip_one_trailing_variant(base) else {
            break;
        };
        if next.len() == base.len() {
            break;
        }
        base = next;
        if let Some(matched) = lookup_price(base) {
            return Some(matched);
        }
    }
    let preview = format!("{base}-preview");
    lookup_price(&preview)
}

pub(crate) struct CostFields<'a> {
    pub(crate) model: &'a str,
    pub(crate) input: f64,
    pub(crate) output: f64,
    pub(crate) reasoning: Option<f64>,
    pub(crate) cache_read: f64,
    pub(crate) cache_write: f64,
    pub(crate) cache_write_1h: f64,
    pub(crate) reported_cost: Option<f64>,
}

pub(crate) fn estimate_cost_values(fields: &CostFields<'_>) -> (Option<f64>, bool) {
    if let Some(c) = fields.reported_cost
        && c.is_finite()
        && c >= 0.0
    {
        return (Some(c), false);
    }
    let Some(price) = price_for(fields.model) else {
        return (None, false);
    };
    let reasoning_val = fields.reasoning.unwrap_or(0.0);
    let write_1h = fields
        .cache_write_1h
        .max(0.0)
        .min(fields.cache_write.max(0.0));
    let write_5m = (fields.cache_write - write_1h).max(0.0);
    let hour_price = price.cache_write_1h.unwrap_or(price.cache_write);
    let cost = fields.input * price.input
        + (fields.output + reasoning_val) * price.output
        + fields.cache_read * price.cache_read
        + write_5m * price.cache_write
        + write_1h * hour_price;
    if cost.is_finite() && cost >= 0.0 {
        (Some(cost), true)
    } else {
        (None, false)
    }
}

pub(crate) fn is_unresolved_model(model: &str) -> bool {
    model.is_empty() || is_agy_placeholder_model(model)
}

#[derive(Debug, Clone)]
pub(crate) struct KeepsNewerFields<'a> {
    pub(crate) model: &'a str,
    pub(crate) input: f64,
    pub(crate) output: f64,
    pub(crate) reasoning: Option<f64>,
    pub(crate) cache_read: f64,
    pub(crate) cache_write: f64,
    pub(crate) cache_write_1h: f64,
    pub(crate) cost: Option<f64>,
}

pub(crate) fn keeps_newer_core(stored: &KeepsNewerFields<'_>, next: &KeepsNewerFields<'_>) -> bool {
    if next.output != stored.output {
        return next.output > stored.output;
    }
    let next_total = next.input
        + next.output
        + next.reasoning.unwrap_or(0.0)
        + next.cache_read
        + next.cache_write;
    let stored_total = stored.input
        + stored.output
        + stored.reasoning.unwrap_or(0.0)
        + stored.cache_read
        + stored.cache_write;
    if next_total != stored_total {
        return next_total > stored_total;
    }
    if next.cache_write_1h != stored.cache_write_1h {
        return next.cache_write_1h > stored.cache_write_1h;
    }
    if is_unresolved_model(stored.model) && !is_unresolved_model(next.model) {
        return true;
    }
    stored.cost.is_none() && next.cost.is_some()
}

pub(crate) fn parse_turn_entry_id_str<'a>(
    key: &'a str,
    session_id: &str,
    model: &str,
) -> Option<&'a str> {
    let prefix = format!("ob:{session_id}:");
    let suffix = format!(":{model}");
    if !key.starts_with(&prefix) || !key.ends_with(&suffix) {
        return None;
    }
    if key.len() <= prefix.len() + suffix.len() {
        return None;
    }
    Some(&key[prefix.len()..key.len() - suffix.len()])
}

pub(crate) fn resolve_zcode_input_tokens_core(
    raw_input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    reported_total: Option<f64>,
) -> f64 {
    let cache_total = cache_read + cache_write;
    if cache_total == 0.0 || raw_input == 0.0 {
        return raw_input;
    }
    if let Some(total) = reported_total
        && total.is_finite()
        && total > 0.0
    {
        let sum_exclusive = raw_input + cache_total + output;
        let sum_inclusive = raw_input + output;
        if (sum_exclusive - total).abs() < (sum_inclusive - total).abs() {
            return raw_input;
        }
        return (raw_input - cache_total).max(0.0);
    }
    if raw_input >= cache_read {
        (raw_input - cache_read).max(0.0)
    } else {
        raw_input
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TurnCostRow {
    pub(crate) model: String,
    pub(crate) input: f64,
    pub(crate) output: f64,
    pub(crate) reasoning: Option<f64>,
    pub(crate) cache_read: f64,
    pub(crate) cache_write: f64,
    pub(crate) cache_write_1h: f64,
    pub(crate) cost: Option<f64>,
}

fn turn_model_total(item: &NativeTurnModelUsage) -> f64 {
    item.input + item.output + item.reasoning.unwrap_or(0.0) + item.cache_read + item.cache_write
}

fn sort_turn_models(models: &mut [NativeTurnModelUsage]) {
    models.sort_by(|a, b| {
        let cost_a = a.cost_usd.unwrap_or(-1.0);
        let cost_b = b.cost_usd.unwrap_or(-1.0);
        let cost_ord = cost_b.total_cmp(&cost_a);
        if cost_ord != Ordering::Equal {
            return cost_ord;
        }
        let tok_ord = turn_model_total(b).total_cmp(&turn_model_total(a));
        if tok_ord != Ordering::Equal {
            return tok_ord;
        }
        a.model.cmp(&b.model)
    });
}

pub(crate) fn build_turn_usage_core(
    rows: &[TurnCostRow],
    subscription: Option<bool>,
) -> Option<NativeTurnUsage> {
    struct Grouped {
        model: String,
        input: f64,
        output: f64,
        reasoning: f64,
        cache_read: f64,
        cache_write: f64,
        cost_usd: Option<f64>,
        has_unpriced: bool,
        from_price_list: bool,
    }

    let mut items: Vec<Grouped> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    for row in rows {
        let reasoning = row.reasoning.unwrap_or(0.0);
        let total = row.input + row.output + reasoning + row.cache_read + row.cache_write;
        if total <= 0.0 {
            continue;
        }
        let (est_cost, from_price_list) = estimate_cost_values(&CostFields {
            model: &row.model,
            input: row.input,
            output: row.output,
            reasoning: row.reasoning,
            cache_read: row.cache_read,
            cache_write: row.cache_write,
            cache_write_1h: row.cache_write_1h,
            reported_cost: row.cost,
        });
        let model = canonical_model(&row.model);
        if let Some(&idx) = index.get(&model) {
            let existing = &mut items[idx];
            existing.input += row.input;
            existing.output += row.output;
            existing.reasoning += reasoning;
            existing.cache_read += row.cache_read;
            existing.cache_write += row.cache_write;
            match est_cost {
                None => existing.has_unpriced = true,
                Some(cost) => {
                    existing.cost_usd = Some(existing.cost_usd.unwrap_or(0.0) + cost);
                    if from_price_list {
                        existing.from_price_list = true;
                    }
                }
            }
        } else {
            let idx = items.len();
            index.insert(model.clone(), idx);
            items.push(Grouped {
                model,
                input: row.input,
                output: row.output,
                reasoning,
                cache_read: row.cache_read,
                cache_write: row.cache_write,
                cost_usd: est_cost,
                has_unpriced: est_cost.is_none(),
                from_price_list,
            });
        }
    }

    if items.is_empty() {
        return None;
    }

    let mut total_cost: Option<f64> = None;
    let mut has_unpriced_model = false;
    let mut used_price_list = false;
    let mut models = Vec::with_capacity(items.len());

    for item in items {
        match item.cost_usd {
            None => has_unpriced_model = true,
            Some(cost) => {
                total_cost = Some(total_cost.unwrap_or(0.0) + cost);
                if item.has_unpriced {
                    has_unpriced_model = true;
                }
                if item.from_price_list {
                    used_price_list = true;
                }
            }
        }
        models.push(NativeTurnModelUsage {
            model: item.model,
            input: item.input,
            output: item.output,
            reasoning: (item.reasoning > 0.0).then_some(item.reasoning),
            cache_read: item.cache_read,
            cache_write: item.cache_write,
            cost_usd: item.cost_usd,
        });
    }

    sort_turn_models(&mut models);
    Some(NativeTurnUsage {
        models,
        cost_usd: total_cost,
        partial_cost: (total_cost.is_some() && has_unpriced_model).then_some(true),
        subscription,
        prices_as_of: used_price_list.then(|| price_catalog().as_of.clone()),
    })
}

// ---------------------------------------------------------------------------
// N-API types & exports
// ---------------------------------------------------------------------------

#[napi(object, object_from_js = false)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeModelPrice {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_hour: Option<f64>,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeRowCostInput {
    pub model: String,
    pub input: f64,
    pub output: f64,
    pub reasoning: Option<f64>,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_hour: f64,
    pub cost: Option<f64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeRowCostEstimate {
    pub cost_usd: Option<f64>,
    pub from_price_list: bool,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeTokenTotalsInput {
    pub total: Option<f64>,
    pub input: f64,
    pub output: f64,
    pub thought: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

#[napi(object)]
#[derive(Debug, Clone)]
pub struct NativeModelTokensInput {
    pub model: String,
    pub tokens: NativeTokenTotalsInput,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeRecordedTurn {
    pub session_id: String,
    pub acp_session_id: String,
    pub agent_id: String,
    pub project: Option<String>,
    pub turn_entry_id: String,
    pub at: f64,
    pub tokens: Option<NativeTokenTotalsInput>,
    pub models: Vec<NativeModelTokensInput>,
    pub model: Option<String>,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeTurnModelUsage {
    pub model: String,
    pub input: f64,
    pub output: f64,
    pub reasoning: Option<f64>,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cost_usd: Option<f64>,
}

#[napi(object, use_nullable = true)]
#[derive(Debug, Clone, PartialEq)]
pub struct NativeTurnUsage {
    pub models: Vec<NativeTurnModelUsage>,
    pub cost_usd: Option<f64>,
    pub partial_cost: Option<bool>,
    pub subscription: Option<bool>,
    pub prices_as_of: Option<String>,
}

#[napi]
pub fn usage_canonical_model(model: String) -> String {
    canonical_model(&model)
}

#[napi]
pub fn usage_normalize_model(name: Option<String>) -> String {
    normalize_model(name.as_deref())
}

#[napi]
pub fn usage_prices_as_of() -> String {
    price_catalog().as_of.clone()
}

#[napi]
pub fn usage_price_for(model: String) -> Option<NativeModelPrice> {
    price_for(&model).map(|p| NativeModelPrice {
        input: p.input,
        output: p.output,
        cache_read: p.cache_read,
        cache_write: p.cache_write,
        cache_write_hour: p.cache_write_1h,
    })
}

#[napi]
pub fn usage_estimate_row_cost(row: NativeRowCostInput) -> NativeRowCostEstimate {
    let (cost_usd, from_price_list) = estimate_cost_values(&CostFields {
        model: &row.model,
        input: row.input,
        output: row.output,
        reasoning: row.reasoning,
        cache_read: row.cache_read,
        cache_write: row.cache_write,
        cache_write_1h: row.cache_write_hour,
        reported_cost: row.cost,
    });
    NativeRowCostEstimate {
        cost_usd,
        from_price_list,
    }
}

#[napi]
pub fn usage_keeps_newer(stored: NativeRowCostInput, next: NativeRowCostInput) -> bool {
    keeps_newer_core(
        &KeepsNewerFields {
            model: &stored.model,
            input: stored.input,
            output: stored.output,
            reasoning: stored.reasoning,
            cache_read: stored.cache_read,
            cache_write: stored.cache_write,
            cache_write_1h: stored.cache_write_hour,
            cost: stored.cost,
        },
        &KeepsNewerFields {
            model: &next.model,
            input: next.input,
            output: next.output,
            reasoning: next.reasoning,
            cache_read: next.cache_read,
            cache_write: next.cache_write,
            cache_write_1h: next.cache_write_hour,
            cost: next.cost,
        },
    )
}

#[napi]
pub fn usage_record_rows(turn: NativeRecordedTurn) -> Vec<NativeUsageRow> {
    let reported: Vec<NativeModelTokensInput> = if !turn.models.is_empty() {
        turn.models
    } else if let Some(tokens) = turn.tokens {
        vec![NativeModelTokensInput {
            model: turn.model.unwrap_or_default(),
            tokens,
        }]
    } else {
        Vec::new()
    };

    let harness = harness_of(&turn.agent_id);
    let apart = REASONING_APART.contains(&harness);
    let mut rows: Vec<NativeUsageRow> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    for entry in reported {
        let model = normalize_model(Some(&entry.model));
        let key = format!("ob:{}:{}:{}", turn.session_id, turn.turn_entry_id, model);
        let row = if let Some(&idx) = index.get(&key) {
            &mut rows[idx]
        } else {
            let idx = rows.len();
            index.insert(key.clone(), idx);
            rows.push(NativeUsageRow {
                key,
                source: "kettu".to_string(),
                agent_id: turn.agent_id.clone(),
                session_id: Some(turn.acp_session_id.clone()),
                project: turn.project.clone(),
                model,
                at: turn.at,
                input: 0.0,
                output: 0.0,
                reasoning: apart.then_some(0.0),
                cache_read: 0.0,
                cache_write: 0.0,
                cache_write_hour: 0.0,
                turn: 0,
                cost: None,
                copied: None,
            });
            &mut rows[idx]
        };
        row.input += entry.tokens.input;
        row.output += entry.tokens.output;
        let thought = entry.tokens.thought.unwrap_or(0.0);
        let base = entry.tokens.input
            + entry.tokens.output
            + entry.tokens.cache_read.unwrap_or(0.0)
            + entry.tokens.cache_write.unwrap_or(0.0);
        // Qwen providers disagree on whether output already includes reasoning.
        if thought > 0.0
            && (apart || (harness == "qwen" && entry.tokens.total == Some(base + thought)))
        {
            *row.reasoning.get_or_insert(0.0) += thought;
        }
        row.cache_read += entry.tokens.cache_read.unwrap_or(0.0);
        row.cache_write += entry.tokens.cache_write.unwrap_or(0.0);
    }

    let mut recorded: Vec<NativeUsageRow> = rows
        .into_iter()
        .filter(|row| {
            row.input + row.output + row.reasoning.unwrap_or(0.0) + row.cache_read + row.cache_write
                > 0.0
        })
        .collect();
    if let Some(first) = recorded.first_mut() {
        first.turn = 1;
    }
    recorded
}

#[napi]
pub fn usage_parse_turn_entry_id(key: String, session_id: String, model: String) -> Option<String> {
    parse_turn_entry_id_str(&key, &session_id, &model).map(str::to_string)
}

#[napi]
pub fn usage_build_turn_usage(
    rows: Vec<NativeRowCostInput>,
    subscription: Option<bool>,
) -> Option<NativeTurnUsage> {
    let internal: Vec<TurnCostRow> = rows
        .into_iter()
        .map(|row| TurnCostRow {
            model: row.model,
            input: row.input,
            output: row.output,
            reasoning: row.reasoning,
            cache_read: row.cache_read,
            cache_write: row.cache_write,
            cache_write_1h: row.cache_write_hour,
            cost: row.cost,
        })
        .collect();
    build_turn_usage_core(&internal, subscription)
}

#[napi]
pub fn usage_reprice_turn_usage(usage: NativeTurnUsage) -> Option<NativeTurnUsage> {
    if usage.cost_usd.is_some() && usage.partial_cost != Some(true) {
        return None;
    }
    let mut changed = false;
    let mut total_cost: Option<f64> = None;
    let mut has_unpriced_model = false;
    let mut used_price_list = false;
    let mut next_models = Vec::with_capacity(usage.models.len());

    for mut item in usage.models {
        if let Some(existing_cost) = item.cost_usd {
            total_cost = Some(total_cost.unwrap_or(0.0) + existing_cost);
            next_models.push(item);
            continue;
        }
        let normalized = normalize_model(Some(&item.model));
        let (est_cost, from_price_list) = estimate_cost_values(&CostFields {
            model: &normalized,
            input: item.input,
            output: item.output,
            reasoning: item.reasoning,
            cache_read: item.cache_read,
            cache_write: item.cache_write,
            cache_write_1h: 0.0,
            reported_cost: None,
        });
        let Some(cost) = est_cost else {
            has_unpriced_model = true;
            next_models.push(item);
            continue;
        };
        changed = true;
        total_cost = Some(total_cost.unwrap_or(0.0) + cost);
        if from_price_list {
            used_price_list = true;
        }
        item.cost_usd = Some(cost);
        next_models.push(item);
    }

    if !changed {
        return None;
    }

    sort_turn_models(&mut next_models);
    Some(NativeTurnUsage {
        models: next_models,
        cost_usd: total_cost,
        partial_cost: (total_cost.is_some() && has_unpriced_model).then_some(true),
        subscription: usage.subscription,
        prices_as_of: if used_price_list {
            Some(price_catalog().as_of.clone())
        } else {
            usage.prices_as_of
        },
    })
}

#[napi]
pub fn usage_resolve_zcode_input_tokens(
    raw_input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
    reported_total: Option<f64>,
) -> f64 {
    resolve_zcode_input_tokens_core(raw_input, output, cache_read, cache_write, reported_total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn price_for_matches_variants_and_dotted_versions() {
        assert_eq!(
            price_for("gemini-4-argon-high").map(|p| p.input),
            price_for("gemini-4-argon").map(|p| p.input)
        );
        assert_eq!(
            price_for("claude-opus-5-5-max").map(|p| p.input),
            price_for("claude-opus-5-5").map(|p| p.input)
        );
        assert_eq!(
            price_for("gpt-6-3-astra-persistent").map(|p| p.input),
            price_for("gpt-6.3-astra").map(|p| p.input)
        );
        assert_eq!(
            price_for("gpt-6.3-astra-2026-12-01-persistent").map(|p| p.input),
            price_for("gpt-6.3-astra").map(|p| p.input)
        );
        assert_eq!(
            price_for("gemini-4-hydrogen-tiered-xhigh").map(|p| p.input),
            price_for("gemini-4-hydrogen").map(|p| p.input)
        );
        assert!(price_for("non-existent-model-xyz").is_none());
    }

    #[test]
    fn keeps_newer_prefers_output_total_cache_hour_resolved_model_and_cost() {
        let base = KeepsNewerFields {
            model: "model_placeholder_m532",
            input: 1000.0,
            output: 500.0,
            reasoning: None,
            cache_read: 4000.0,
            cache_write: 0.0,
            cache_write_1h: 0.0,
            cost: None,
        };
        let resolved = KeepsNewerFields {
            model: "gemini-4-neon",
            ..base.clone()
        };
        assert!(keeps_newer_core(&base, &resolved));
        assert!(!keeps_newer_core(&resolved, &base));
        assert!(!keeps_newer_core(
            &base,
            &KeepsNewerFields {
                model: "",
                ..base.clone()
            }
        ));
        let with_cost = KeepsNewerFields {
            cost: Some(0.1),
            ..resolved.clone()
        };
        assert!(keeps_newer_core(&resolved, &with_cost));
        assert!(!keeps_newer_core(&with_cost, &resolved));
    }

    #[test]
    fn zcode_input_token_disambiguation() {
        assert_eq!(
            resolve_zcode_input_tokens_core(1000.0, 200.0, 800.0, 0.0, Some(1200.0)),
            200.0
        );
        assert_eq!(
            resolve_zcode_input_tokens_core(100.0, 200.0, 900.0, 0.0, Some(1200.0)),
            100.0
        );
        assert_eq!(
            resolve_zcode_input_tokens_core(1000.0, 200.0, 800.0, 0.0, None),
            200.0
        );
    }
}
