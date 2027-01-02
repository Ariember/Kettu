//! Sidebar bottom-left PlanRing: mirrors upstream `features/account/plan-ring.tsx`,
//! `components/plan-rings.tsx`, `features/account/model.ts`, and `lib/plan-ring-agent.ts`.
use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, TAU};

use gpui::{
    Anchor, Context, Div, FontWeight, Hsla, LineCap, SharedString, anchored, canvas, deferred, div,
    point, prelude::*, px,
};
use time::OffsetDateTime;

use crate::{
    Page, Workbench,
    pages::kit::{px_val, stroke_arc_path},
    session::{LimitAmount as SessionLimitAmount, PlanLimit as SessionPlanLimit},
    sidebar::{SidebarPopup, agent_mark_color, popover_shadows},
    ui::{Theme, col, icon, motion::HoverPart, row},
    usage_live::{PlanAmount, PlanBalance, PlanCard, PlanLimit},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LimitLevel {
    Ok,
    Warn,
    Bad,
}

impl LimitLevel {
    pub(crate) fn rank(self) -> u32 {
        match self {
            Self::Ok => 0,
            Self::Warn => 1,
            Self::Bad => 2,
        }
    }

    pub(crate) fn stroke_color(self, t: Theme) -> Hsla {
        match self {
            Self::Ok => t.c("limit-ok"),
            Self::Warn => t.c("limit-warn"),
            Self::Bad => t.c("limit-bad"),
        }
    }

    pub(crate) fn text_color(self, t: Theme) -> Hsla {
        match self {
            Self::Ok => t.c("text-primary"),
            Self::Warn => t.c("warning"),
            Self::Bad => t.c("danger"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RingWindowKind {
    FiveHour,
    SevenDay,
    Monthly,
    Annual,
    Budget,
    Usage,
    Unlimited,
}

impl RingWindowKind {
    pub(crate) fn duration_index(self) -> usize {
        match self {
            Self::FiveHour => 0,
            Self::SevenDay => 1,
            Self::Monthly => 2,
            Self::Annual => 3,
            Self::Budget => 4,
            Self::Usage => 5,
            Self::Unlimited => 6,
        }
    }

    fn canonical_id(self) -> &'static str {
        match self {
            Self::FiveHour => "five_hour",
            Self::SevenDay => "seven_day",
            Self::Monthly => "monthly",
            Self::Annual => "annual",
            Self::Budget => "budget",
            Self::Usage => "usage",
            Self::Unlimited => "unlimited",
        }
    }

    pub(crate) fn short_label(self, t: Theme) -> &'static str {
        match self {
            Self::FiveHour => t.tr("5h", "5小时"),
            Self::SevenDay => t.tr("7d", "7天"),
            Self::Monthly => t.tr("30d", "30天"),
            Self::Annual => t.tr("1y", "1年"),
            Self::Budget => t.tr("Budget", "预算"),
            Self::Usage => t.tr("Usage", "用量"),
            Self::Unlimited => t.tr("Unlimited", "无限制"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CardWindow {
    pub(crate) id: String,
    pub(crate) window: RingWindowKind,
    pub(crate) model: Option<String>,
    /// Whole percentage used (0..=100); 0 once its reset has passed.
    pub(crate) percent: u8,
    pub(crate) level: LimitLevel,
    pub(crate) label: String,
    pub(crate) amount: Option<PlanAmount>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BalanceTotal {
    pub(crate) amount: f64,
    pub(crate) currency: String,
    pub(crate) wallets: Vec<PlanBalance>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RingCardRef {
    pub(crate) key: String,
    pub(crate) agent_id: String,
}

#[derive(Clone, Debug)]
pub(crate) struct ResolvedPlanRing {
    pub(crate) card: PlanCard,
    /// Display order (outermost ring first) for the compact sidebar ring.
    pub(crate) ring_windows: Vec<CardWindow>,
    /// Shown in place of rings when the account reports balances and no plan windows.
    pub(crate) balance: Option<BalanceTotal>,
    /// Window IDs holding back the active model, used to mark "Current" in hover details.
    pub(crate) holding_windows: HashSet<String>,
    pub(crate) aria_label: SharedString,
    pub(crate) expired_key: Option<String>,
}

pub(crate) fn now_ms() -> i64 {
    (OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

pub(crate) fn shown_percent(used: u8, show_left: bool) -> u8 {
    let clamped = used.min(100);
    if show_left {
        100u8.saturating_sub(clamped)
    } else {
        clamped
    }
}

pub(crate) fn limit_level(used_percent: Option<f64>, state: &str) -> LimitLevel {
    if state == "reached" {
        return LimitLevel::Bad;
    }
    let used = used_percent.unwrap_or(0.0).round() as i64;
    if used >= 90 {
        LimitLevel::Bad
    } else if used >= 70 {
        LimitLevel::Warn
    } else {
        LimitLevel::Ok
    }
}

fn ring_kind_of(window: &str) -> Option<(RingWindowKind, bool)> {
    if window.starts_with("five_hour_") {
        return Some((RingWindowKind::FiveHour, true));
    }
    if window.starts_with("seven_day_") {
        return Some((RingWindowKind::SevenDay, true));
    }
    let kind = match window {
        "five_hour" | "rolling" => RingWindowKind::FiveHour,
        "seven_day" | "weekly" => RingWindowKind::SevenDay,
        "monthly" => RingWindowKind::Monthly,
        "annual" => RingWindowKind::Annual,
        "budget" => RingWindowKind::Budget,
        "usage" => RingWindowKind::Usage,
        "unlimited" => RingWindowKind::Unlimited,
        _ => return None,
    };
    Some((kind, false))
}

fn scope_of_limit(limit: &PlanLimit) -> Option<String> {
    if let Some(scope) = limit
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(scope.to_owned());
    }
    if let Some((_, rest)) = limit.label.split_once(" · ") {
        let rest = rest.trim();
        if !rest.is_empty() {
            return Some(rest.to_owned());
        }
    }
    if let Some(pool) = limit
        .pool
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(pool.to_owned());
    }
    if let Some(rest) = limit
        .window
        .strip_prefix("five_hour_")
        .or_else(|| limit.window.strip_prefix("seven_day_"))
    {
        let label = rest
            .split('_')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
        if !label.is_empty() {
            return Some(label);
        }
    }
    None
}

/// Converts a card's limits into display-ordered `CardWindow`s (outermost ring / top row first),
/// mirroring upstream `cardWindows` + `orderPlanWindows`.
pub(crate) fn card_windows(limits: &[PlanLimit], now: i64) -> Vec<CardWindow> {
    let mut rings: Vec<CardWindow> = Vec::new();
    for limit in limits {
        let Some((kind, scoped)) = ring_kind_of(&limit.window) else {
            continue;
        };
        let Some(used_percent) = limit.used_percent else {
            continue;
        };
        let id = if scoped {
            limit.window.clone()
        } else {
            kind.canonical_id().to_owned()
        };
        if rings.iter().any(|r| r.id == id) {
            continue;
        }
        let stale = limit.resets_at.is_some_and(|at| at <= now);
        let model = if scoped { scope_of_limit(limit) } else { None };
        rings.push(CardWindow {
            id,
            window: kind,
            model,
            percent: if stale {
                0
            } else {
                used_percent.round().clamp(0.0, 100.0) as u8
            },
            level: if stale {
                LimitLevel::Ok
            } else {
                limit_level(limit.used_percent, &limit.state)
            },
            label: limit.label.clone(),
            amount: limit.amount.clone(),
        });
    }
    order_plan_windows(rings)
}

fn order_plan_windows(entries: Vec<CardWindow>) -> Vec<CardWindow> {
    let mut scope_counts: HashMap<String, usize> = HashMap::new();
    let mut has_base_pool = false;
    let indexed: Vec<(usize, Option<String>, usize, bool, CardWindow)> = entries
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let scope_key = item
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_lowercase);
            let length = item.window.duration_index();
            let per_model = scope_key.is_some();
            if let Some(key) = &scope_key {
                *scope_counts.entry(key.clone()).or_insert(0) += 1;
            } else {
                has_base_pool = true;
            }
            (index, scope_key, length, per_model, item)
        })
        .collect();

    let has_multi_window_group = scope_counts.values().any(|&c| c > 1);
    let mut indexed = indexed;
    if !has_base_pool && has_multi_window_group {
        let mut group_order: HashMap<String, usize> = HashMap::new();
        for (_, scope_key, _, _, _) in &indexed {
            if let Some(key) = scope_key {
                let next = group_order.len();
                group_order.entry(key.clone()).or_insert(next);
            }
        }
        let fallback_rank = group_order.len();
        indexed.sort_by(|a, b| {
            let ra =
                a.1.as_deref()
                    .and_then(|k| group_order.get(k).copied())
                    .unwrap_or(fallback_rank);
            let rb =
                b.1.as_deref()
                    .and_then(|k| group_order.get(k).copied())
                    .unwrap_or(fallback_rank);
            ra.cmp(&rb)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(&b.0))
        });
    } else {
        indexed.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then_with(|| a.3.cmp(&b.3))
                .then_with(|| a.0.cmp(&b.0))
        });
    }
    indexed.into_iter().map(|(_, _, _, _, item)| item).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModelFamily {
    Gemini,
    Claude,
    Gpt,
}

fn word_list(text: &str) -> Vec<String> {
    let mut normalized = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        // Normalize `4.0` -> `4` when `.0` is not followed by another digit.
        if i > 0
            && bytes[i - 1].is_ascii_digit()
            && bytes[i] == b'.'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'0'
            && !bytes.get(i + 2).is_some_and(u8::is_ascii_digit)
        {
            i += 2;
            continue;
        }
        normalized.push((bytes[i] as char).to_ascii_lowercase());
        i += 1;
    }
    normalized
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn strip_effort_tokens(tokens: &[String]) -> Vec<String> {
    const EFFORT: &[&str] = &[
        "low", "medium", "high", "xhigh", "minimal", "max", "thinking",
    ];
    let mut end = tokens.len();
    while end > 0 && EFFORT.contains(&tokens[end - 1].as_str()) {
        end -= 1;
    }
    if end == 0 || end == tokens.len() {
        return tokens.to_vec();
    }
    let core = &tokens[..end];
    if core.iter().any(|w| !w.bytes().all(|b| b.is_ascii_digit())) {
        core.to_vec()
    } else {
        tokens.to_vec()
    }
}

fn model_families(tokens: &HashSet<String>) -> HashSet<ModelFamily> {
    let mut out = HashSet::new();
    if tokens.contains("gemini")
        || (tokens.contains("orchestrator")
            && ["neon", "carbon", "argon", "hydrogen"]
                .iter()
                .any(|code| tokens.contains(*code)))
    {
        out.insert(ModelFamily::Gemini);
    }
    if ["claude", "opus", "sonnet", "haiku", "fable"]
        .iter()
        .any(|w| tokens.contains(*w))
    {
        out.insert(ModelFamily::Claude);
    }
    if ["gpt", "chatgpt", "openai", "codex", "o1", "o3", "o4"]
        .iter()
        .any(|w| tokens.contains(*w))
        || tokens
            .iter()
            .any(|w| w.starts_with("gpt") && w.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
    {
        out.insert(ModelFamily::Gpt);
    }
    out
}

fn strip_models_suffix(s: &str) -> &str {
    let trimmed = s.trim();
    for suffix in [" models", " model", " Models", " Model"] {
        if let Some(head) = trimmed.strip_suffix(suffix) {
            return head.trim();
        }
    }
    trimmed
}

fn scope_branches(scope: &str) -> Vec<Vec<String>> {
    let base = strip_models_suffix(scope);
    let mut branches = Vec::new();
    for part in base.split([',', '/', '&']) {
        for sub in part.split(" and ") {
            for sub2 in sub.split(" AND ") {
                for piece in sub2.split(" or ") {
                    let words = word_list(strip_models_suffix(piece));
                    if !words.is_empty() {
                        branches.push(words);
                    }
                }
            }
        }
    }
    branches
}

fn family_pool_families(branches: &[Vec<String>]) -> HashSet<ModelFamily> {
    let mut out = HashSet::new();
    for branch in branches {
        if branch.len() != 1 {
            continue;
        }
        match branch[0].as_str() {
            "gemini" => {
                out.insert(ModelFamily::Gemini);
            }
            "claude" => {
                out.insert(ModelFamily::Claude);
            }
            "gpt" | "chatgpt" | "openai" => {
                out.insert(ModelFamily::Gpt);
            }
            _ => {}
        }
    }
    out
}

fn has_family_overlap(a: &HashSet<ModelFamily>, b: &HashSet<ModelFamily>) -> bool {
    !a.is_empty() && !b.is_empty() && a.iter().any(|f| b.contains(f))
}

fn matches_model_name(own: &HashSet<String>, name: &str) -> bool {
    let tokens = word_list(name);
    if tokens.is_empty() {
        return false;
    }
    if tokens.iter().all(|w| own.contains(w)) {
        return true;
    }
    let core = strip_effort_tokens(&tokens);
    core.len() < tokens.len() && core.iter().all(|w| own.contains(w))
}

/// Filters plan limits to those holding back `active_model`, matching `@shared/plan-limits`
/// `limitsForModel`.
pub(crate) fn limits_for_model<'a>(
    limits: &'a [PlanLimit],
    active_model: Option<&str>,
) -> Vec<&'a PlanLimit> {
    let raw = active_model.map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return limits
            .iter()
            .filter(|limit| {
                if limit.models.iter().any(|m| !m.trim().is_empty()) {
                    return false;
                }
                let Some(scope) = scope_of_limit(limit) else {
                    return true;
                };
                let scope_words: HashSet<String> = word_list(&scope).into_iter().collect();
                let families = model_families(&scope_words);
                let is_pool_scope = scope.to_ascii_lowercase().ends_with("model")
                    || scope.to_ascii_lowercase().ends_with("models");
                families.is_empty() && !is_pool_scope
            })
            .collect();
    }

    let own: HashSet<String> = word_list(raw).into_iter().collect();
    let own_families = model_families(&own);

    struct Analyzed<'a> {
        limit: &'a PlanLimit,
        families: HashSet<ModelFamily>,
        is_pool_scope: bool,
        is_grouped: bool,
        is_scoped: bool,
        exact_model: bool,
        exact_scope: bool,
        family_pool: bool,
        same_family: bool,
        disjoint_family: bool,
    }

    let analyzed: Vec<Analyzed<'a>> = limits
        .iter()
        .map(|limit| {
            let listed: Vec<&str> = limit
                .models
                .iter()
                .map(|m| m.trim())
                .filter(|m| !m.is_empty())
                .collect();
            let scope = scope_of_limit(limit);
            let branches = scope.as_deref().map(scope_branches).unwrap_or_default();
            let mut all_tokens: HashSet<String> = HashSet::new();
            for m in &listed {
                all_tokens.extend(word_list(m));
            }
            if let Some(s) = &scope {
                all_tokens.extend(word_list(s));
            }
            let families = model_families(&all_tokens);
            let pool_families = family_pool_families(&branches);
            let is_pool_scope = scope.as_deref().is_some_and(|s| {
                let low = s.trim().to_ascii_lowercase();
                low.ends_with("model") || low.ends_with("models")
            });
            let is_grouped = !listed.is_empty();
            let is_scoped = is_grouped
                || (scope.is_some()
                    && (!families.is_empty() || is_pool_scope || !branches.is_empty()));
            let exact_model = is_grouped && listed.iter().any(|n| matches_model_name(&own, n));
            let exact_scope = branches
                .iter()
                .any(|branch| !branch.is_empty() && branch.iter().all(|w| own.contains(w)));
            let family_pool = has_family_overlap(&own_families, &pool_families);
            let same_family = has_family_overlap(&own_families, &families);
            let disjoint_family = !own_families.is_empty() && !families.is_empty() && !same_family;
            Analyzed {
                limit,
                families,
                is_pool_scope,
                is_grouped,
                is_scoped,
                exact_model,
                exact_scope,
                family_pool,
                same_family,
                disjoint_family,
            }
        })
        .collect();

    let has_exact_grouped_model = analyzed.iter().any(|e| e.is_grouped && e.exact_model);
    let has_exact_grouped_scope =
        !has_exact_grouped_model && analyzed.iter().any(|e| e.is_grouped && e.exact_scope);
    let has_family_grouped = !has_exact_grouped_model
        && !has_exact_grouped_scope
        && analyzed
            .iter()
            .any(|e| e.is_grouped && (e.family_pool || e.same_family));

    analyzed
        .into_iter()
        .filter(|e| {
            if !e.is_scoped {
                return true;
            }
            if e.is_grouped {
                if has_exact_grouped_model {
                    return e.exact_model;
                }
                if has_exact_grouped_scope {
                    return e.exact_scope;
                }
                if has_family_grouped {
                    return e.family_pool || e.same_family;
                }
                if e.disjoint_family {
                    return false;
                }
                if !e.families.is_empty() || e.is_pool_scope {
                    return false;
                }
                return own_families.is_empty();
            }
            e.exact_scope || e.family_pool || (e.same_family && e.is_pool_scope)
        })
        .map(|e| e.limit)
        .collect()
}

fn is_limit_exhausted(limit: &PlanLimit, now: i64) -> bool {
    if limit.extra_usage {
        return false;
    }
    if limit.resets_at.is_some_and(|at| at <= now) {
        return false;
    }
    limit.state == "reached" || limit.used_percent.is_some_and(|p| p.round() >= 100.0)
}

fn limit_tightness_rank(limit: &PlanLimit, now: i64) -> f64 {
    if is_limit_exhausted(limit, now) {
        1000.0
    } else if limit.resets_at.is_some_and(|at| at <= now) {
        0.0
    } else {
        limit.used_percent.unwrap_or(-1.0)
    }
}

struct PoolBucket<'a> {
    scope: Option<String>,
    short_name: String,
    limits: Vec<&'a PlanLimit>,
    families: HashSet<ModelFamily>,
}

fn group_limit_pools<'a>(limits: &'a [PlanLimit]) -> Vec<PoolBucket<'a>> {
    let mut pools: Vec<PoolBucket<'a>> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for limit in limits {
        let scope = scope_of_limit(limit);
        let key = scope
            .as_deref()
            .map(str::to_lowercase)
            .unwrap_or_else(|| "__plan__".to_owned());
        let mut tokens: HashSet<String> = HashSet::new();
        for m in &limit.models {
            tokens.extend(word_list(m));
        }
        if let Some(s) = &scope {
            tokens.extend(word_list(s));
        }
        tokens.extend(word_list(&limit.window));
        tokens.extend(word_list(&limit.label));
        let fams = model_families(&tokens);

        if let Some(&idx) = by_key.get(&key) {
            pools[idx].limits.push(limit);
            pools[idx].families.extend(fams);
        } else {
            let short_name = scope
                .as_deref()
                .map(strip_models_suffix)
                .filter(|s| !s.is_empty())
                .unwrap_or(&limit.label)
                .to_owned();
            let idx = pools.len();
            by_key.insert(key, idx);
            pools.push(PoolBucket {
                scope,
                short_name,
                limits: vec![limit],
                families: fams,
            });
        }
    }
    pools
}

fn pick_primary_antigravity_pool<'a>(pools: &'a [PoolBucket<'a>]) -> &'a PoolBucket<'a> {
    let pure_gemini: Vec<&PoolBucket<'a>> = pools
        .iter()
        .filter(|p| {
            p.families.contains(&ModelFamily::Gemini)
                && !p.families.contains(&ModelFamily::Claude)
                && !p.families.contains(&ModelFamily::Gpt)
        })
        .collect();
    if !pure_gemini.is_empty() {
        if let Some(broad) = pure_gemini
            .iter()
            .find(|p| p.short_name.eq_ignore_ascii_case("gemini"))
        {
            return broad;
        }
        if let Some(with_5h) = pure_gemini.iter().find(|p| {
            p.limits.iter().any(|l| {
                ring_kind_of(&l.window).is_some_and(|(k, _)| k == RingWindowKind::FiveHour)
            })
        }) {
            return with_5h;
        }
        return pure_gemini[0];
    }
    if let Some(any_gemini) = pools
        .iter()
        .find(|p| p.families.contains(&ModelFamily::Gemini))
    {
        return any_gemini;
    }
    pools
        .iter()
        .find(|p| p.scope.is_none())
        .unwrap_or(&pools[0])
}

/// Computes the compact sidebar ring windows (outermost first) and the active holding window IDs,
/// mirroring upstream `ringSummaryFor` + `summarizeAgentPlanLimits`.
pub(crate) fn summarize_ring_windows(
    card: &PlanCard,
    windows: &[CardWindow],
    now: i64,
    active_model: Option<&str>,
    precomputed_holding: Option<&HashSet<String>>,
) -> (Vec<CardWindow>, HashSet<String>) {
    if windows.is_empty() {
        return (Vec::new(), HashSet::new());
    }
    if card.harness_id == "opencode" {
        return (windows.to_vec(), HashSet::new());
    }

    let pools = group_limit_pools(&card.limits);
    let scoped_pools = pools.iter().filter(|p| p.scope.is_some()).count();
    let has_timed_base = pools
        .iter()
        .any(|p| p.scope.is_none() && p.limits.iter().any(|l| ring_kind_of(&l.window).is_some()));
    let is_multi_pool = card.harness_id == "antigravity" || (scoped_pools >= 2 && !has_timed_base);

    let holding_windows: HashSet<String> = if let Some(pre) = precomputed_holding {
        pre.clone()
    } else if active_model.is_some_and(|m| !m.trim().is_empty()) {
        limits_for_model(&card.limits, active_model)
            .into_iter()
            .map(|l| l.window.clone())
            .collect()
    } else {
        HashSet::new()
    };

    if !is_multi_pool {
        if !holding_windows.is_empty() {
            let matched: Vec<CardWindow> = windows
                .iter()
                .filter(|w| {
                    holding_windows.contains(&w.id)
                        || card.limits.iter().any(|l| {
                            holding_windows.contains(&l.window)
                                && ring_kind_of(&l.window)
                                    .is_some_and(|(k, scoped)| !scoped && k.canonical_id() == w.id)
                        })
                })
                .cloned()
                .collect();
            if !matched.is_empty() {
                return (matched, holding_windows);
            }
        }
        return (windows.to_vec(), holding_windows);
    }

    // Multi-pool harness (e.g. Antigravity): pick the single active model's pool, or default to
    // primary Gemini pool, preserving dual-window concentric display `[seven_day, five_hour]`.
    let selected_pool: &PoolBucket<'_> = if !holding_windows.is_empty() {
        let matched_pools: Vec<&PoolBucket<'_>> = pools
            .iter()
            .filter(|pool| {
                pool.limits
                    .iter()
                    .any(|l| holding_windows.contains(&l.window))
            })
            .collect();
        let scoped_matched: Vec<&PoolBucket<'_>> = matched_pools
            .iter()
            .copied()
            .filter(|p| p.scope.is_some())
            .collect();
        let candidates = if !scoped_matched.is_empty() {
            scoped_matched
        } else {
            matched_pools
        };
        candidates
            .into_iter()
            .max_by(|a, b| {
                let ra = a
                    .limits
                    .iter()
                    .map(|l| limit_tightness_rank(l, now))
                    .fold(-1.0_f64, f64::max);
                let rb = b
                    .limits
                    .iter()
                    .map(|l| limit_tightness_rank(l, now))
                    .fold(-1.0_f64, f64::max);
                ra.total_cmp(&rb)
            })
            .unwrap_or_else(|| {
                if card.harness_id == "antigravity" {
                    pick_primary_antigravity_pool(&pools)
                } else {
                    pools
                        .iter()
                        .find(|p| p.scope.is_none())
                        .unwrap_or(&pools[0])
                }
            })
    } else if card.harness_id == "antigravity" {
        pick_primary_antigravity_pool(&pools)
    } else {
        pools
            .iter()
            .find(|p| p.scope.is_none())
            .unwrap_or(&pools[0])
    };

    let selected_ids: HashSet<&str> = selected_pool
        .limits
        .iter()
        .map(|l| l.window.as_str())
        .collect();
    let mut ring_windows: Vec<CardWindow> = Vec::new();
    for target_kind in [RingWindowKind::SevenDay, RingWindowKind::FiveHour] {
        if let Some(found) = windows
            .iter()
            .find(|w| w.window == target_kind && selected_ids.contains(w.id.as_str()))
        {
            ring_windows.push(found.clone());
        }
    }
    if ring_windows.is_empty() {
        ring_windows = windows
            .iter()
            .filter(|w| selected_ids.contains(w.id.as_str()))
            .cloned()
            .collect();
    }
    if ring_windows.is_empty() {
        ring_windows = windows.to_vec();
    }
    let effective_holding = if holding_windows.is_empty() {
        selected_pool
            .limits
            .iter()
            .map(|l| l.window.clone())
            .collect()
    } else {
        holding_windows
    };
    (ring_windows, effective_holding)
}

pub(crate) fn balance_total(balances: &[PlanBalance]) -> Option<BalanceTotal> {
    let first = balances.first()?;
    let amount = balances
        .iter()
        .filter(|b| b.currency == first.currency)
        .map(|b| b.amount)
        .sum();
    Some(BalanceTotal {
        amount,
        currency: first.currency.clone(),
        wallets: balances.to_vec(),
    })
}

pub(crate) fn format_balance_amount(amount: f64, currency: &str, t: Theme) -> String {
    match currency {
        "USD" => format!("${amount:.2}"),
        "EUR" => format!("€{amount:.2}"),
        "GBP" => format!("£{amount:.2}"),
        "CNY" => format!("¥{amount:.2}"),
        "credits" => format!("{amount:.0} {}", t.tr("credits", "积分")),
        "requests" => format!("{amount:.0} {}", t.tr("premium requests", "高级请求")),
        other => format!("{amount:.2} {other}"),
    }
}

pub(crate) fn has_ring_display(card: &PlanCard, now: i64) -> bool {
    !card_windows(&card.limits, now).is_empty() || balance_total(&card.balances).is_some()
}

fn window_rank(w: &CardWindow) -> u32 {
    w.level.rank() * 1000 + u32::from(w.percent)
}

pub(crate) fn card_rank(card: &PlanCard, now: i64) -> i64 {
    let windows = card_windows(&card.limits, now);
    if windows.is_empty() {
        return -1;
    }
    let (ring_windows, _) = summarize_ring_windows(card, &windows, now, None, None);
    let pool = if ring_windows.is_empty() {
        &windows
    } else {
        &ring_windows
    };
    pool.iter().map(window_rank).max().map_or(-1, i64::from)
}

fn current_card<'a>(
    cards: &[&'a PlanCard],
    key: &str,
    active_model: Option<&str>,
    now: i64,
) -> Option<&'a PlanCard> {
    let provider_prefix = active_model
        .and_then(|m| m.trim().split('/').next())
        .map(str::trim)
        .filter(|p| !p.is_empty() && active_model.is_some_and(|m| m.contains('/')));
    if let Some(prefix) = provider_prefix {
        let provider_key = format!("{key}:{prefix}");
        if let Some(exact) = cards.iter().find(|c| c.card_key() == provider_key) {
            return Some(*exact);
        }
    }
    let mut found: Option<&'a PlanCard> = None;
    for &card in cards {
        let ck = card.card_key();
        let matches = ck == key || ck.starts_with(&format!("{key}:")) || card.agent_id == key;
        if !matches {
            continue;
        }
        if found.is_none_or(|prev| card_rank(card, now) > card_rank(prev, now)) {
            found = Some(card);
        }
    }
    found
}

/// Exact port of upstream `resolvePlanRingCard`:
/// - On a session or New session (`has_agent = true`), shows ONLY that agent's card (or `None`
///   if it reports no windows/balance, clearing `kept`).
/// - On any other page (`has_agent = false`), keeps the last shown card.
pub(crate) fn resolve_plan_ring_card<'a>(
    cards: &'a [PlanCard],
    current_agent_id: Option<&str>,
    kept: Option<&RingCardRef>,
    has_agent: bool,
    active_model: Option<&str>,
    now: i64,
) -> (Option<&'a PlanCard>, Option<RingCardRef>) {
    let displayable: Vec<&'a PlanCard> =
        cards.iter().filter(|c| has_ring_display(c, now)).collect();
    if displayable.is_empty() {
        return (
            None,
            if has_agent || current_agent_id.is_some() {
                None
            } else {
                kept.cloned()
            },
        );
    }

    if let Some(agent_id) = current_agent_id.filter(|s| !s.is_empty()) {
        if let Some(card) = current_card(&displayable, agent_id, active_model, now) {
            return (
                Some(card),
                Some(RingCardRef {
                    key: card.card_key().to_owned(),
                    agent_id: card.agent_id.clone(),
                }),
            );
        }
        return (None, None);
    }
    if has_agent {
        return (None, None);
    }
    let Some(kept_ref) = kept else {
        return (None, None);
    };
    if let Some(card) = current_card(&displayable, &kept_ref.key, None, now)
        .or_else(|| current_card(&displayable, &kept_ref.agent_id, None, now))
    {
        return (
            Some(card),
            Some(RingCardRef {
                key: card.card_key().to_owned(),
                agent_id: card.agent_id.clone(),
            }),
        );
    }
    (None, Some(kept_ref.clone()))
}

/// Orders popover cards with the current account first and the rest by tightest window descending,
/// mirroring upstream `popoverCards`.
pub(crate) fn popover_cards<'a>(
    cards: &'a [PlanCard],
    current_key: Option<&str>,
    now: i64,
) -> Vec<&'a PlanCard> {
    let displayable: Vec<&'a PlanCard> =
        cards.iter().filter(|c| has_ring_display(c, now)).collect();
    let current =
        current_key.and_then(|key| displayable.iter().copied().find(|c| c.card_key() == key));
    let mut others: Vec<&'a PlanCard> = displayable
        .into_iter()
        .filter(|c| current.is_none_or(|cur| !std::ptr::eq(*c, cur)))
        .collect();
    others.sort_by_key(|a| std::cmp::Reverse(card_rank(a, now)));
    let mut out = Vec::with_capacity(others.len() + usize::from(current.is_some()));
    if let Some(cur) = current {
        out.push(cur);
    }
    out.extend(others);
    out
}

pub(crate) fn expired_window_key(card: &PlanCard, now: i64) -> Option<String> {
    let expired: Vec<String> = card
        .limits
        .iter()
        .filter(|l| {
            l.resets_at
                .is_some_and(|at| at <= now && l.observed_at < at)
        })
        .map(|l| format!("{}@{}", l.window, l.resets_at.unwrap_or(0)))
        .collect();
    if expired.is_empty() {
        None
    } else {
        Some(format!("{}\n{}", card.card_key(), expired.join(",")))
    }
}

/// Exact stroke and gap for the 20px compact sidebar ring (`ringSizes` in `plan-ring.tsx`).
pub(crate) fn compact_ring_sizes(count: usize) -> (f32, f32) {
    match count {
        0 | 1 => (2.5, 0.0),
        2 => (2.2, 1.2),
        3 => (1.8, 1.0),
        n => {
            let scale = 4.0 / n as f32;
            (1.5 * scale, 0.75 * scale)
        }
    }
}

/// Stroke and gap for popover card rings (`poolRingStroke` / `ringStroke` in `plan-limit-card.tsx`).
pub(crate) fn card_ring_sizes(count: usize, size: f32) -> (f32, f32) {
    if size <= 33.0 {
        match count {
            0 | 1 => (4.2, 0.0),
            2 => (3.8, 1.8),
            n => {
                let n = n as f32;
                [(3.2, 1.4), (2.6, 1.1), (2.0, 0.9)]
                    .into_iter()
                    .find(|(s, g)| size / 2.0 - n * (s + g) >= *s)
                    .unwrap_or((1.8, 0.8))
            }
        }
    } else {
        match count {
            0 | 1 => (4.5, 0.0),
            2 => (4.0, 2.0),
            3 => (3.5, 1.5),
            n => {
                let n = n as f32;
                [(3.2, 1.3), (2.6, 1.1), (2.0, 0.9)]
                    .into_iter()
                    .find(|(s, g)| size / 2.0 - n * (s + g) >= *s)
                    .unwrap_or((1.8, 0.8))
            }
        }
    }
}

/// Concentric rings matching upstream `<PlanRings>`: `rings` is ordered innermost-first (`i = 0`
/// innermost, `i = len - 1` outermost), each entry carrying `(shown_percent, level)`.
pub(crate) fn render_plan_rings(
    rings: &[(u8, LimitLevel)],
    size: f32,
    stroke: f32,
    gap: f32,
    neutral_track: bool,
    t: Theme,
) -> Div {
    let count = rings.len();
    let center_offset = size / 2.0;
    let track_neutral = t.c("bg-selected");
    let tint_alpha = if t.dark { 0.24 } else { 0.16 };
    let specs: Vec<(f32, f32, Hsla)> = rings
        .iter()
        .enumerate()
        .map(|(i, &(pct, level))| {
            let from_outer = count - 1 - i;
            let r = (center_offset - stroke / 2.0 - from_outer as f32 * (stroke + gap)).max(1.0);
            let share = (pct.min(100) as f32) / 100.0;
            (r, share, level.stroke_color(t))
        })
        .collect();

    div().flex_none().size(px(size)).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let center = point(
                    px(px_val(bounds.origin.x) + center_offset),
                    px(px_val(bounds.origin.y) + center_offset),
                );
                for &(r, share, color) in &specs {
                    let track = if neutral_track {
                        track_neutral
                    } else {
                        color.opacity(tint_alpha)
                    };
                    if let Some(path) =
                        stroke_arc_path(center, r, -FRAC_PI_2, TAU - 0.001, stroke, LineCap::Butt)
                    {
                        window.paint_path(path, track);
                    }
                    if share > 0.0 {
                        let cap = if share < 1.0 {
                            LineCap::Round
                        } else {
                            LineCap::Butt
                        };
                        let sweep = if share >= 1.0 {
                            TAU - 0.001
                        } else {
                            TAU * share
                        };
                        if let Some(path) =
                            stroke_arc_path(center, r, -FRAC_PI_2, sweep, stroke, cap)
                        {
                            window.paint_path(path, color);
                        }
                    }
                }
            },
        )
        .size_full(),
    )
}

fn ring_aria_label(
    card: &PlanCard,
    windows: &[CardWindow],
    balance: Option<&BalanceTotal>,
    show_left: bool,
    t: Theme,
) -> String {
    let account = &card.name;
    let body = if let Some(bal) = balance {
        let amount = format_balance_amount(bal.amount, &bal.currency, t);
        if bal.wallets.len() > 1 {
            let wallets = bal
                .wallets
                .iter()
                .map(|w| {
                    format!(
                        "{} {}",
                        w.label,
                        format_balance_amount(w.amount, &w.currency, t)
                    )
                })
                .collect::<Vec<_>>()
                .join(" · ");
            if t.zh {
                format!("{account} · 余额 {amount}（{wallets}）")
            } else {
                format!("{account} · Balance {amount} ({wallets})")
            }
        } else if t.zh {
            format!("{account} · 余额 {amount}")
        } else {
            format!("{account} · Balance {amount}")
        }
    } else {
        let parts = windows
            .iter()
            .map(|w| {
                let pct = shown_percent(w.percent, show_left);
                let name = match &w.model {
                    Some(scope) => format!(
                        "{} · {}",
                        w.window.short_label(t),
                        strip_models_suffix(scope)
                    ),
                    None => w.window.short_label(t).to_owned(),
                };
                match (t.zh, show_left) {
                    (true, true) => format!("{name} 剩余 {pct}%"),
                    (true, false) => format!("{name} 已用 {pct}%"),
                    (false, true) => format!("{name} {pct}% left"),
                    (false, false) => format!("{name} {pct}% used"),
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");
        format!("{account} · {parts}")
    };
    if t.zh {
        format!("套餐限额：{body}")
    } else {
        format!("Plan limits: {body}")
    }
}

pub(crate) fn to_session_plan_limits(
    card: &PlanCard,
    holding: impl Fn(&PlanLimit) -> bool,
) -> Vec<SessionPlanLimit> {
    card.limits
        .iter()
        .map(|lim| {
            let kind = lim
                .kind
                .clone()
                .or_else(|| ring_kind_of(&lim.window).map(|(k, _)| k.canonical_id().to_owned()));
            let scope = lim.scope.clone().or_else(|| {
                ring_kind_of(&lim.window)
                    .filter(|(_, scoped)| *scoped)
                    .and_then(|_| scope_of_limit(lim))
            });
            SessionPlanLimit {
                window: lim.window.clone(),
                label: lim.label.clone(),
                used_percent: lim.used_percent,
                resets_at: lim.resets_at,
                state: lim.state.clone(),
                amount: lim.amount.as_ref().map(|a| SessionLimitAmount {
                    used: a.used,
                    total: a.total,
                    unit: a.unit.clone(),
                }),
                models: lim.models.clone(),
                kind,
                count: lim.count,
                scope,
                provider: None,
                holding: holding(lim),
            }
        })
        .collect()
}

pub(crate) fn demo_plan_cards(t: Theme) -> Vec<PlanCard> {
    let now = now_ms();
    let sample_tier = Some(t.tr("Sample", "预览样例").to_owned());
    vec![
        PlanCard {
            id: "claude-code".into(),
            agent_id: "claude-code".into(),
            harness_id: "claude-code".into(),
            agent_name: Some("Claude Code".into()),
            name: "Claude Code".into(),
            tier: sample_tier.clone(),
            limits: vec![
                PlanLimit {
                    window: "five_hour".into(),
                    label: "5-hour".into(),
                    state: "ok".into(),
                    used_percent: Some(42.0),
                    resets_at: Some(now + 102 * 60_000),
                    observed_at: now,
                    kind: Some("five_hour".into()),
                    ..Default::default()
                },
                PlanLimit {
                    window: "seven_day".into(),
                    label: "Weekly".into(),
                    state: "ok".into(),
                    used_percent: Some(61.0),
                    resets_at: Some(now + 4 * 86_400_000),
                    observed_at: now,
                    kind: Some("seven_day".into()),
                    ..Default::default()
                },
            ],
            balances: Vec::new(),
        },
        PlanCard {
            id: "codex".into(),
            agent_id: "codex".into(),
            harness_id: "codex".into(),
            agent_name: Some("Codex".into()),
            name: "Codex".into(),
            tier: sample_tier.clone(),
            limits: vec![
                PlanLimit {
                    window: "five_hour".into(),
                    label: "5-hour".into(),
                    state: "ok".into(),
                    used_percent: Some(19.0),
                    resets_at: Some(now + 240 * 60_000),
                    observed_at: now,
                    kind: Some("five_hour".into()),
                    ..Default::default()
                },
                PlanLimit {
                    window: "seven_day".into(),
                    label: "Weekly".into(),
                    state: "ok".into(),
                    used_percent: Some(34.0),
                    resets_at: Some(now + 5 * 86_400_000),
                    observed_at: now,
                    kind: Some("seven_day".into()),
                    ..Default::default()
                },
            ],
            balances: Vec::new(),
        },
        PlanCard {
            id: "antigravity".into(),
            agent_id: "antigravity".into(),
            harness_id: "antigravity".into(),
            agent_name: Some("Google Antigravity".into()),
            name: "Google Antigravity".into(),
            tier: sample_tier,
            limits: vec![
                PlanLimit {
                    window: "five_hour_gemini_models".into(),
                    label: "5-hour · Gemini Models".into(),
                    state: "ok".into(),
                    used_percent: Some(7.0),
                    resets_at: Some(now + 210 * 60_000),
                    observed_at: now,
                    pool: Some("Gemini".into()),
                    kind: Some("five_hour".into()),
                    scope: Some("Gemini Models".into()),
                    ..Default::default()
                },
                PlanLimit {
                    window: "seven_day_gemini_models".into(),
                    label: "Weekly · Gemini Models".into(),
                    state: "ok".into(),
                    used_percent: Some(65.0),
                    resets_at: Some(now + 3 * 86_400_000),
                    observed_at: now,
                    pool: Some("Gemini".into()),
                    kind: Some("seven_day".into()),
                    scope: Some("Gemini Models".into()),
                    ..Default::default()
                },
                PlanLimit {
                    window: "five_hour_claude_and_gpt_models".into(),
                    label: "5-hour · Claude and GPT Models".into(),
                    state: "ok".into(),
                    used_percent: Some(0.0),
                    resets_at: Some(now + 210 * 60_000),
                    observed_at: now,
                    pool: Some("Claude & GPT".into()),
                    kind: Some("five_hour".into()),
                    scope: Some("Claude and GPT Models".into()),
                    ..Default::default()
                },
                PlanLimit {
                    window: "seven_day_claude_and_gpt_models".into(),
                    label: "Weekly · Claude and GPT Models".into(),
                    state: "ok".into(),
                    used_percent: Some(52.0),
                    resets_at: Some(now + 3 * 86_400_000),
                    observed_at: now,
                    pool: Some("Claude & GPT".into()),
                    kind: Some("seven_day".into()),
                    scope: Some("Claude and GPT Models".into()),
                    ..Default::default()
                },
            ],
            balances: Vec::new(),
        },
    ]
}

fn demo_agent_id_for_mark(mark: &str) -> Option<&'static str> {
    match mark {
        "ClaudeMark" => Some("claude-code"),
        "CodexMark" => Some("codex"),
        "AntigravityMark" => Some("antigravity"),
        _ => None,
    }
}

fn synthetic_card_from_session_plan(
    agent_id: &str,
    agent_name: &str,
    plan: &crate::session::UsagePlan,
) -> Option<PlanCard> {
    if plan.limits.is_empty() {
        return None;
    }
    let harness_id = agent_id.split('~').next().unwrap_or(agent_id).to_owned();
    let limits: Vec<PlanLimit> = plan
        .limits
        .iter()
        .map(|l| PlanLimit {
            window: l.window.clone(),
            label: l.label.clone(),
            state: l.state.clone(),
            used_percent: l.used_percent,
            resets_at: l.resets_at,
            observed_at: 0,
            pool: None,
            amount: l.amount.as_ref().map(|a| PlanAmount {
                used: a.used,
                total: a.total,
                unit: a.unit.clone(),
            }),
            models: l.models.clone(),
            extra_usage: false,
            kind: l.kind.clone(),
            count: l.count,
            scope: l.scope.clone(),
        })
        .collect();
    Some(PlanCard {
        id: agent_id.to_owned(),
        agent_id: agent_id.to_owned(),
        harness_id,
        agent_name: Some(agent_name.to_owned()),
        name: agent_name.to_owned(),
        tier: plan.label.clone(),
        limits,
        balances: Vec::new(),
    })
}

impl Workbench {
    pub(crate) fn show_plan_limit_left(&self) -> bool {
        if self.live.is_some() {
            self.settings.usage_show_left
        } else {
            self.settings.usage_show_left || self.pages.usage.is_left_view()
        }
    }

    pub(crate) fn resolve_sidebar_plan_ring(
        &self,
        demo_signed_in: bool,
    ) -> Option<ResolvedPlanRing> {
        let t = self.theme;
        let now = now_ms();
        let show_left = self.show_plan_limit_left();
        let has_agent = self.page == Page::Chat;

        let (current_agent_id, active_model, precomputed_holding, session_fallback_card) =
            if has_agent {
                if let Some(session) = self.sessions.get(self.active) {
                    if let Some(live) = &self.live {
                        let agent_id = (!session.live.agent_id.is_empty())
                            .then_some(session.live.agent_id.as_str());
                        let active_model = session.active_model_name().or_else(|| {
                            let id = agent_id?;
                            live.agents()
                                .iter()
                                .find(|a| a.id == id)
                                .and_then(|a| a.model.as_deref())
                        });
                        let holding = session.host_info.plan.as_ref().map(|p| {
                            p.limits
                                .iter()
                                .filter(|l| l.holding)
                                .map(|l| l.window.clone())
                                .collect::<HashSet<String>>()
                        });
                        let fallback = agent_id.and_then(|id| {
                            let plan = session.host_info.plan.as_ref()?;
                            let name = live
                                .agents()
                                .iter()
                                .find(|a| a.id == id)
                                .map(|a| a.name.as_str())
                                .unwrap_or(id);
                            synthetic_card_from_session_plan(id, name, plan)
                        });
                        (
                            agent_id.map(str::to_owned),
                            active_model.map(str::to_owned),
                            holding,
                            fallback,
                        )
                    } else if demo_signed_in {
                        let id = demo_agent_id_for_mark(session.agent).map(str::to_owned);
                        (id, session.host_info.model.clone(), None, None)
                    } else {
                        return None;
                    }
                } else {
                    (None, None, None, None)
                }
            } else {
                if self.live.is_none() && !demo_signed_in {
                    return None;
                }
                (None, None, None, None)
            };

        let mut cards = if self.live.is_some() {
            std::borrow::Cow::Borrowed(self.live_usage.plan_cards())
        } else {
            std::borrow::Cow::Owned(demo_plan_cards(t))
        };
        if let Some(fallback) = session_fallback_card
            && !cards.iter().any(|card| card.agent_id == fallback.agent_id)
        {
            cards.to_mut().push(fallback);
        }
        if self.live.is_some() {
            let native_empty = cards.is_empty();
            for group in &self.live_usage.external_quotas().groups {
                if native_empty
                    || self
                        .live_usage
                        .ring_external_sources
                        .contains(&group.source.source_key)
                {
                    for card in group.plan_cards(true) {
                        cards.to_mut().push(card);
                    }
                }
            }
        }
        let cards_slice = cards.as_ref();

        let kept_prev = self.sidebar.kept_plan_card.borrow().clone();
        let (card_opt, next_kept) = resolve_plan_ring_card(
            cards_slice,
            current_agent_id.as_deref(),
            kept_prev.as_ref(),
            has_agent,
            active_model.as_deref(),
            now,
        );
        if kept_prev != next_kept {
            *self.sidebar.kept_plan_card.borrow_mut() = next_kept;
        }
        let card = card_opt?.clone();
        let all_windows = card_windows(&card.limits, now);
        let matches_shown = current_agent_id.as_deref().is_some_and(|id| {
            card.agent_id == id
                || card.card_key() == id
                || card.card_key().starts_with(&format!("{id}:"))
        });
        let (ring_windows, holding_windows) = if matches_shown {
            summarize_ring_windows(
                &card,
                &all_windows,
                now,
                active_model.as_deref(),
                precomputed_holding.as_ref().filter(|s| !s.is_empty()),
            )
        } else {
            summarize_ring_windows(&card, &all_windows, now, None, None)
        };
        let balance = if ring_windows.is_empty() {
            balance_total(&card.balances)
        } else {
            None
        };
        if ring_windows.is_empty() && balance.is_none() {
            return None;
        }
        let aria_label = SharedString::new(ring_aria_label(
            &card,
            &ring_windows,
            balance.as_ref(),
            show_left,
            t,
        ));
        let expired_key = expired_window_key(&card, now);

        Some(ResolvedPlanRing {
            card,
            ring_windows,
            balance,
            holding_windows,
            aria_label,
            expired_key,
        })
    }

    fn hover_plan_ring(&mut self, part: HoverPart, over: bool, cx: &mut Context<Self>) {
        let over = self.sidebar.plan_hover.update(part, over);
        if self.sidebar.plan_ring_hovered == over || (over && self.sidebar.has_popup()) {
            return;
        }
        let delay = std::time::Duration::from_millis(if over { 350 } else { 120 });
        self.sidebar.plan_hover.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |this, cx| {
                this.sidebar.plan_ring_hovered = over && !this.sidebar.has_popup();
                cx.notify();
            });
        }));
    }

    pub(crate) fn render_plan_ring_button(
        &self,
        resolved: &ResolvedPlanRing,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.render_plan_ring_button_inner(resolved, false, cx)
    }

    pub(super) fn render_plan_ring_button_for_activity_bar(
        &self,
        resolved: &ResolvedPlanRing,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.render_plan_ring_button_inner(resolved, true, cx)
    }

    fn render_plan_ring_button_inner(
        &self,
        resolved: &ResolvedPlanRing,
        activity_bar: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme;
        let show_left = self.show_plan_limit_left();
        let pop_open = matches!(self.sidebar.popup, Some(SidebarPopup::PlanLimits));
        let usage_active = self.page == Page::Usage || pop_open;
        let hover_bg = t.c("shell-hover");
        let btn_size = if activity_bar { 36.0 } else { 28.0 };
        let radius = if activity_bar { 10.0 } else { 8.0 };

        let mut btn =
            crate::ui::test_target(row(), "plan-ring")
                .id("sidebar-plan-rings")
                .role(gpui::Role::Button)
                .aria_label(resolved.aria_label.clone())
                .aria_expanded(pop_open)
                .h(px(btn_size))
                .rounded(px(radius))
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .focusable()
                .tab_stop(true)
                .focus_visible(|s| s.bg(t.c("control-on-tint")))
                .when(usage_active, |b| b.bg(t.c("shell-select")))
                .hover(move |s| s.bg(hover_bg))
                .on_hover(cx.listener(|this, &over, _, cx| {
                    this.hover_plan_ring(HoverPart::Trigger, over, cx)
                }))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.sidebar.plan_hover = Default::default();
                    this.sidebar.plan_ring_hovered = false;
                    if matches!(this.sidebar.popup, Some(SidebarPopup::PlanLimits)) {
                        this.sidebar.popup = None;
                    } else {
                        this.sidebar.popup = Some(SidebarPopup::PlanLimits);
                        let focus = cx.focus_handle().tab_stop(true);
                        this.live_usage.plan_first_focus = Some(focus.clone());
                        focus.focus(window, cx);
                        this.refresh_live_plan_limits(None, cx);
                        if this.live_usage.external_in_flight.is_none() {
                            this.refresh_live_external_quotas(None, false, cx);
                        }
                    }
                    cx.notify();
                }));

        if let Some(bal) = &resolved.balance {
            btn = btn
                .when(activity_bar, |el| {
                    el.w(px(btn_size)).px(px(2.)).overflow_hidden()
                })
                .when(!activity_bar, |el| el.px(px(6.)))
                .child(
                    div()
                        .text_size(px(if activity_bar { 10.0 } else { 12.0 }))
                        .line_height(px(16.))
                        .text_color(t.c("text-secondary"))
                        .child(format_balance_amount(bal.amount, &bal.currency, t)),
                );
        } else {
            let (stroke, gap) = compact_ring_sizes(resolved.ring_windows.len());
            let rings: Vec<(u8, LimitLevel)> = resolved
                .ring_windows
                .iter()
                .rev()
                .map(|w| (shown_percent(w.percent, show_left), w.level))
                .collect();
            btn = btn
                .w(px(btn_size))
                .child(render_plan_rings(&rings, 20.0, stroke, gap, true, t));
        }

        btn
    }

    pub(crate) fn render_plan_ring_hover_card(
        &self,
        resolved: &ResolvedPlanRing,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.sidebar.plan_ring_hovered || self.sidebar.has_popup() {
            return None;
        }
        let t = self.theme;
        let now = now_ms();
        let show_left = self.show_plan_limit_left();
        let card = &resolved.card;
        let mark = crate::host::live::mark(&card.harness_id);
        let has_limits = !card.limits.is_empty();
        let session_limits = to_session_plan_limits(card, |limit| {
            resolved.holding_windows.is_empty() || resolved.holding_windows.contains(&limit.window)
        });

        let header = row()
            .w_full()
            .min_w_0()
            .justify_between()
            .gap(px(8.))
            .when(has_limits, |el| el.mb(px(10.)))
            .child(
                row()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        row()
                            .size(px(18.))
                            .rounded(px(5.))
                            .bg(t.c("bg-selected"))
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(mark, 12.0, agent_mark_color(mark, t))),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.c("text-primary"))
                            .child(card.display_agent_name().to_owned()),
                    ),
            )
            .when_some(
                card.tier.as_deref().filter(|s| !s.is_empty()),
                |el, tier| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.))
                            .h(px(18.))
                            .rounded(px(5.))
                            .bg(t.c("composer-chip-hover"))
                            .text_size(px(11.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.c("composer-text"))
                            .child(tier.to_owned()),
                    )
                },
            );

        let body = col()
            .id("sidebar-plan-hover-card")
            .occlude()
            .on_hover(
                cx.listener(|this, &over, _, cx| this.hover_plan_ring(HoverPart::Popup, over, cx)),
            )
            .w(px(308.0))
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(t.c("bg-surface"))
            .border_1()
            .border_color(t.c("border-default"))
            .shadow(popover_shadows(t))
            .text_size(px(12.0))
            .line_height(px(16.0))
            .text_color(t.c("shell-ink"))
            .child(header)
            .when(has_limits, |el| {
                el.child(crate::composer::usage::render_plan_limit_groups(
                    "sidebar-plan-hover",
                    &session_limits,
                    show_left,
                    now,
                    284.0,
                    t,
                ))
            })
            .when(!card.balances.is_empty(), |el| {
                el.child(
                    col()
                        .mt(px(8.0))
                        .pt(px(8.0))
                        .gap(px(4.0))
                        .border_t_1()
                        .border_color(t.c("border-subtle"))
                        .children(card.balances.iter().map(|bal| {
                            row()
                                .justify_between()
                                .gap(px(8.0))
                                .text_size(px(11.5))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(t.c("text-tertiary"))
                                        .child(bal.label.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.c("text-primary"))
                                        .child(format_balance_amount(bal.amount, &bal.currency, t)),
                                )
                        })),
                )
            });

        let hover_x = if self.settings.activity_sidebar {
            56.0
        } else {
            10.0
        };
        let hover_margin = if self.settings.activity_sidebar {
            12.0
        } else {
            52.0
        };
        Some(
            deferred(
                anchored()
                    .position(point(px(hover_x), px(99999.0)))
                    .anchor(Anchor::BottomLeft)
                    .snap_to_window_with_margin(px(hover_margin))
                    .child(crate::ui::motion::enter(
                        body,
                        "plan-hover-in",
                        (0., 4.),
                        200,
                        t,
                    )),
            )
            .with_priority(29)
            .into_any_element(),
        )
    }

    /// Triggers a one-shot background refresh when the active ring's window reset time has passed.
    pub(crate) fn maybe_refresh_expired_plan_ring(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none() || self.native_host() || !self.services_ready() {
            return;
        }
        let Some(resolved) = self.resolve_sidebar_plan_ring(false) else {
            self.live_usage.last_expired_refresh = None;
            return;
        };
        let Some(expired_key) = resolved.expired_key else {
            self.live_usage.last_expired_refresh = None;
            return;
        };
        if self.live_usage.last_expired_refresh.as_deref() == Some(expired_key.as_str()) {
            return;
        }
        self.live_usage.last_expired_refresh = Some(expired_key);
        self.refresh_live_plan_limits(Some(&resolved.card.agent_id), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lim(window: &str, label: &str, used: f64, state: &str) -> PlanLimit {
        PlanLimit {
            window: window.into(),
            label: label.into(),
            state: state.into(),
            used_percent: Some(used),
            resets_at: Some(2_000_000),
            observed_at: 1_000_000,
            ..Default::default()
        }
    }

    fn antigravity_card() -> PlanCard {
        PlanCard {
            id: "antigravity".into(),
            agent_id: "antigravity".into(),
            harness_id: "antigravity".into(),
            agent_name: Some("Google Antigravity".into()),
            name: "Google Antigravity".into(),
            tier: Some("AI Ultra".into()),
            limits: vec![
                PlanLimit {
                    pool: Some("Gemini".into()),
                    scope: Some("Gemini Models".into()),
                    ..lim(
                        "five_hour_gemini_models",
                        "5-hour · Gemini Models",
                        15.0,
                        "ok",
                    )
                },
                PlanLimit {
                    pool: Some("Gemini".into()),
                    scope: Some("Gemini Models".into()),
                    ..lim(
                        "seven_day_gemini_models",
                        "Weekly · Gemini Models",
                        65.0,
                        "ok",
                    )
                },
                PlanLimit {
                    pool: Some("Claude & GPT".into()),
                    scope: Some("Claude and GPT Models".into()),
                    ..lim(
                        "five_hour_claude_and_gpt_models",
                        "5-hour · Claude and GPT Models",
                        80.0,
                        "warning",
                    )
                },
                PlanLimit {
                    pool: Some("Claude & GPT".into()),
                    scope: Some("Claude and GPT Models".into()),
                    ..lim(
                        "seven_day_claude_and_gpt_models",
                        "Weekly · Claude and GPT Models",
                        92.0,
                        "ok",
                    )
                },
            ],
            balances: Vec::new(),
        }
    }

    fn codex_card() -> PlanCard {
        PlanCard {
            id: "codex".into(),
            agent_id: "codex".into(),
            harness_id: "codex".into(),
            agent_name: Some("Codex".into()),
            name: "Codex".into(),
            tier: Some("ChatGPT Plus".into()),
            limits: vec![
                lim("five_hour", "5-hour", 19.0, "ok"),
                lim("seven_day", "Weekly", 34.0, "ok"),
            ],
            balances: Vec::new(),
        }
    }

    fn balance_only_card() -> PlanCard {
        PlanCard {
            id: "deepseek".into(),
            agent_id: "deepseek".into(),
            harness_id: "deepseek".into(),
            agent_name: Some("DeepSeek".into()),
            name: "DeepSeek".into(),
            tier: None,
            limits: Vec::new(),
            balances: vec![
                PlanBalance {
                    label: "Granted".into(),
                    amount: 5.0,
                    currency: "CNY".into(),
                },
                PlanBalance {
                    label: "Top-up".into(),
                    amount: 7.5,
                    currency: "CNY".into(),
                },
            ],
        }
    }

    #[test]
    fn shown_percent_and_limit_level_match_upstream_thresholds() {
        assert_eq!(shown_percent(34, false), 34);
        assert_eq!(shown_percent(34, true), 66);
        assert_eq!(shown_percent(100, true), 0);

        assert_eq!(limit_level(Some(69.4), "ok"), LimitLevel::Ok);
        assert_eq!(limit_level(Some(69.5), "ok"), LimitLevel::Warn);
        assert_eq!(limit_level(Some(89.4), "ok"), LimitLevel::Warn);
        assert_eq!(limit_level(Some(89.6), "ok"), LimitLevel::Bad);
        assert_eq!(limit_level(Some(10.0), "reached"), LimitLevel::Bad);
    }

    #[test]
    fn card_windows_orders_longest_outermost_and_resets_expired_windows() {
        let mut c = codex_card();
        c.limits[0].resets_at = Some(500_000);
        c.limits[0].used_percent = Some(95.0);
        c.limits[0].state = "reached".into();
        let windows = card_windows(&c.limits, 1_500_000);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].window, RingWindowKind::SevenDay);
        assert_eq!(windows[0].percent, 34);
        assert_eq!(windows[1].window, RingWindowKind::FiveHour);
        assert_eq!(windows[1].percent, 0);
        assert_eq!(windows[1].level, LimitLevel::Ok);
    }

    #[test]
    fn antigravity_ring_summary_picks_active_model_pool() {
        let card = antigravity_card();
        let all = card_windows(&card.limits, 1_500_000);
        assert_eq!(all.len(), 4);

        // Gemini model -> Gemini pool [seven_day, five_hour].
        let (gem, _) =
            summarize_ring_windows(&card, &all, 1_500_000, Some("Gemini 4 Neon (High)"), None);
        assert_eq!(
            gem.iter()
                .map(|w| (w.id.as_str(), w.percent))
                .collect::<Vec<_>>(),
            vec![
                ("seven_day_gemini_models", 65),
                ("five_hour_gemini_models", 15)
            ]
        );

        // Claude model -> Claude & GPT pool [seven_day, five_hour].
        let (claude, _) =
            summarize_ring_windows(&card, &all, 1_500_000, Some("Claude Opus 4.6"), None);
        assert_eq!(
            claude
                .iter()
                .map(|w| (w.id.as_str(), w.percent, w.level))
                .collect::<Vec<_>>(),
            vec![
                ("seven_day_claude_and_gpt_models", 92, LimitLevel::Bad),
                ("five_hour_claude_and_gpt_models", 80, LimitLevel::Warn),
            ]
        );

        // No model -> defaults to Antigravity Gemini primary pool.
        let (default_pool, _) = summarize_ring_windows(&card, &all, 1_500_000, None, None);
        assert_eq!(
            default_pool
                .iter()
                .map(|w| w.id.as_str())
                .collect::<Vec<_>>(),
            vec!["seven_day_gemini_models", "five_hour_gemini_models"]
        );
    }

    #[test]
    fn resolve_plan_ring_card_never_shows_another_agents_card_on_session_pages() {
        let cards = vec![codex_card(), antigravity_card(), balance_only_card()];
        let now = 1_500_000;

        // Session on codex -> shows codex and records kept ref.
        let (card, kept) = resolve_plan_ring_card(&cards, Some("codex"), None, true, None, now);
        assert_eq!(card.map(|c| c.agent_id.as_str()), Some("codex"));
        assert_eq!(kept.as_ref().map(|k| k.agent_id.as_str()), Some("codex"));

        // Navigating to Settings (has_agent = false) keeps codex card.
        let (kept_card, kept2) =
            resolve_plan_ring_card(&cards, None, kept.as_ref(), false, None, now);
        assert_eq!(kept_card.map(|c| c.agent_id.as_str()), Some("codex"));
        assert_eq!(kept2, kept);

        // Switching to a session whose agent has no limits shows nothing and clears kept.
        let (missing, kept3) =
            resolve_plan_ring_card(&cards, Some("pi"), kept.as_ref(), true, None, now);
        assert!(missing.is_none());
        assert!(kept3.is_none());

        // Balance-only agent resolves cleanly.
        let (bal_card, _) = resolve_plan_ring_card(&cards, Some("deepseek"), None, true, None, now);
        let bal = balance_total(&bal_card.unwrap().balances).unwrap();
        assert!((bal.amount - 12.5).abs() < 1e-6);
        assert_eq!(bal.currency, "CNY");
    }

    #[test]
    fn opencode_provider_prefix_selects_matching_provider_card() {
        let cards = vec![
            PlanCard {
                id: "opencode:openai".into(),
                agent_id: "opencode".into(),
                harness_id: "opencode".into(),
                name: "OpenAI".into(),
                limits: vec![lim("five_hour", "5-hour", 10.0, "ok")],
                ..Default::default()
            },
            PlanCard {
                id: "opencode:anthropic".into(),
                agent_id: "opencode".into(),
                harness_id: "opencode".into(),
                name: "Anthropic".into(),
                limits: vec![lim("five_hour", "5-hour", 85.0, "warning")],
                ..Default::default()
            },
        ];
        let (card, _) = resolve_plan_ring_card(
            &cards,
            Some("opencode"),
            None,
            true,
            Some("openai/gpt-5"),
            1_500_000,
        );
        assert_eq!(card.map(PlanCard::card_key), Some("opencode:openai"));

        // Without provider prefix, picks tightest provider card.
        let (tightest, _) =
            resolve_plan_ring_card(&cards, Some("opencode"), None, true, None, 1_500_000);
        assert_eq!(tightest.map(PlanCard::card_key), Some("opencode:anthropic"));
    }

    #[test]
    fn popover_cards_places_current_first_then_tightest_window() {
        let cards = vec![codex_card(), antigravity_card(), balance_only_card()];
        let ordered = popover_cards(&cards, Some("codex"), 1_500_000);
        assert_eq!(
            ordered.iter().map(|c| c.card_key()).collect::<Vec<_>>(),
            vec!["codex", "antigravity", "deepseek"]
        );
    }

    #[test]
    fn compact_ring_sizes_match_upstream_breakpoints() {
        assert_eq!(compact_ring_sizes(1), (2.5, 0.0));
        assert_eq!(compact_ring_sizes(2), (2.2, 1.2));
        assert_eq!(compact_ring_sizes(3), (1.8, 1.0));
        assert_eq!(compact_ring_sizes(4), (1.5, 0.75));
        assert_eq!(compact_ring_sizes(5), (1.2, 0.6));
    }

    #[test]
    fn expired_window_key_detects_past_resets_after_observation() {
        let mut c = codex_card();
        c.limits[0].observed_at = 1_000;
        c.limits[0].resets_at = Some(2_000);
        assert_eq!(expired_window_key(&c, 1_500), None);
        assert_eq!(
            expired_window_key(&c, 2_500),
            Some("codex\nfive_hour@2000".to_owned())
        );
        // Once re-observed after reset, does not trigger again.
        c.limits[0].observed_at = 2_100;
        assert_eq!(expired_window_key(&c, 2_500), None);
    }
}
