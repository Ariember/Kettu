//! Plan-limit evaluation and pause/resume tracking for native routines.
//!
//! Mirrors `src/shared/plan-limits.ts` (`unattendedLimits`, `holdingLimit`, `limitsForModel`)
//! and `src/agent-host/routines/scheduler.ts` (`LimitPause`, `PAUSE_WITHOUT_RESET_MS`,
//! `LIMITS_FRESH_MS`) while reading cached limits from `<profile>/state/agents.json`,
//! `state/agent-options.json`, and `state/agent-providers.json` or live host updates.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::storage::{MAX_SMALL_JSON_BYTES, read_safe_json};

pub const NEAR_PERCENT: i64 = 90;
pub const LIMITS_FRESH_MS: i64 = 10 * 60_000;
pub const PAUSE_WITHOUT_RESET_MS: i64 = 60 * 60_000;

const PROVIDER_CHOICE_PREFIX: &str = "kettu-provider:";
const EFFORT_WORDS: &[&str] = &[
    "low", "medium", "high", "xhigh", "minimal", "max", "thinking",
];
const ORCHESTRATOR_CODENAMES: &[&str] = &["neon", "carbon", "argon", "hydrogen"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanLimit {
    pub window: String,
    pub label: String,
    #[serde(default)]
    pub used_percent: Option<f64>,
    #[serde(default)]
    pub resets_at: Option<i64>,
    pub state: String,
    pub observed_at: i64,
    #[serde(default)]
    pub extra_usage: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitPause {
    pub agent_id: String,
    pub model: Option<String>,
    pub window: String,
    pub label: String,
    pub used_percent: Option<f64>,
    pub resets_at: Option<i64>,
    pub state: String,
    pub since: i64,
    pub until: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PauseChange {
    Began,
    Changed,
    Lifted,
    TimeUp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseEvent {
    pub agent_id: String,
    pub model: Option<String>,
    pub pause: Option<LimitPause>,
    pub change: PauseChange,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModelChoiceInfo {
    pub(crate) value: String,
    pub(crate) name: String,
    pub(crate) model_id: Option<String>,
    pub(crate) description: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ModelOptionInfo {
    pub(crate) id: String,
    pub(crate) value: String,
    pub(crate) choices: Vec<ModelChoiceInfo>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct CachedLimitsContext {
    pub(crate) limits: HashMap<String, Vec<PlanLimit>>,
    pub(crate) model_options: HashMap<String, ModelOptionInfo>,
    pub(crate) official_disabled: HashSet<String>,
}

impl CachedLimitsContext {
    pub(crate) fn load(profile: &Path) -> Result<Self, &'static str> {
        let mut ctx = Self::default();

        if let Some(val) = read_safe_json(
            profile,
            &["state", "agent-providers.json"],
            MAX_SMALL_JSON_BYTES,
        )? && let Some(obj) = val.as_object()
            && obj.get("version").and_then(Value::as_u64) == Some(1)
            && let Some(agents) = obj.get("agents").and_then(Value::as_object)
        {
            for (id, entry) in agents {
                if entry
                    .as_object()
                    .and_then(|o| o.get("officialDisabled"))
                    .and_then(Value::as_bool)
                    == Some(true)
                {
                    ctx.official_disabled.insert(id.clone());
                }
            }
        }

        if let Some(val) = read_safe_json(profile, &["state", "agents.json"], MAX_SMALL_JSON_BYTES)?
            && let Some(obj) = val.as_object()
            && obj.get("version").and_then(Value::as_u64) == Some(1)
            && let Some(agents) = obj.get("agents").and_then(Value::as_object)
        {
            for (id, entry) in agents {
                let Some(arr) = entry
                    .as_object()
                    .and_then(|o| o.get("limits"))
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                let parsed: Vec<PlanLimit> = arr.iter().filter_map(parse_plan_limit).collect();
                if !parsed.is_empty() {
                    ctx.limits.insert(id.clone(), parsed);
                }
            }
        }

        if let Some(val) = read_safe_json(
            profile,
            &["state", "agent-options.json"],
            MAX_SMALL_JSON_BYTES,
        )? && let Some(obj) = val.as_object()
            && obj.get("version").and_then(Value::as_u64) == Some(1)
            && let Some(agents) = obj.get("agents").and_then(Value::as_object)
        {
            for (id, entry) in agents {
                let Some(eobj) = entry.as_object() else {
                    continue;
                };
                let Some(config) = eobj.get("config").and_then(Value::as_array) else {
                    continue;
                };
                let remembered = eobj.get("remembered").and_then(Value::as_object);
                for item in config {
                    let Some(cobj) = item.as_object() else {
                        continue;
                    };
                    if cobj.get("category").and_then(Value::as_str) != Some("model")
                        || cobj.get("type").and_then(Value::as_str) != Some("select")
                    {
                        continue;
                    }
                    let Some(opt_id) = cobj.get("id").and_then(Value::as_str) else {
                        continue;
                    };
                    let raw_value = remembered
                        .and_then(|m| m.get(opt_id))
                        .and_then(Value::as_str)
                        .or_else(|| cobj.get("value").and_then(Value::as_str))
                        .unwrap_or("");
                    let mut choices = Vec::new();
                    if let Some(raw_choices) = cobj.get("choices").and_then(Value::as_array) {
                        for ch in raw_choices {
                            let Some(ch_obj) = ch.as_object() else {
                                continue;
                            };
                            let Some(val_str) = ch_obj.get("value").and_then(Value::as_str) else {
                                continue;
                            };
                            let name_str = ch_obj
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or(val_str);
                            choices.push(ModelChoiceInfo {
                                value: val_str.to_owned(),
                                name: name_str.to_owned(),
                                model_id: ch_obj
                                    .get("modelId")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                description: ch_obj
                                    .get("description")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                            });
                        }
                    }
                    ctx.model_options.insert(
                        id.clone(),
                        ModelOptionInfo {
                            id: opt_id.to_owned(),
                            value: raw_value.to_owned(),
                            choices,
                        },
                    );
                    break;
                }
            }
        }

        Ok(ctx)
    }
}

pub(crate) fn parse_plan_limit(raw: &Value) -> Option<PlanLimit> {
    let obj = raw.as_object()?;
    let window = obj.get("window")?.as_str()?.trim();
    let label = obj.get("label")?.as_str()?.trim();
    let state = obj.get("state")?.as_str()?;
    if window.is_empty() || label.is_empty() || !matches!(state, "ok" | "warning" | "reached") {
        return None;
    }
    let used_percent = match obj.get("usedPercent") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let f = v.as_f64()?;
            if !f.is_finite() {
                return None;
            }
            Some(f.clamp(0.0, 100.0))
        }
    };
    let resets_at = match obj.get("resetsAt") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let f = v.as_f64()?;
            if !f.is_finite() {
                return None;
            }
            Some(f.trunc() as i64)
        }
    };
    let observed_at = obj
        .get("observedAt")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0)?
        .trunc() as i64;
    let extra_usage = obj
        .get("extraUsage")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let models = obj
        .get("models")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(PlanLimit {
        window: window.to_owned(),
        label: label.to_owned(),
        used_percent,
        resets_at,
        state: state.to_owned(),
        observed_at,
        extra_usage,
        models,
    })
}

/// Recognizes third-party Model API provider choices (`kettu-provider:<providerId>/<modelId>`),
/// matching `src/shared/agent-providers.ts::decodeProviderModelChoice`.
pub(crate) fn is_provider_model_choice(value: &str) -> bool {
    let Some(rest) = value.strip_prefix(PROVIDER_CHOICE_PREFIX) else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    slash > 0 && slash + 1 < rest.len()
}

pub(crate) fn bypasses_official_limits(
    agent_id: &str,
    model: Option<&str>,
    official_disabled: &HashSet<String>,
) -> bool {
    if official_disabled.contains(agent_id) {
        return true;
    }
    model.is_some_and(is_provider_model_choice)
}

/// Resolves the effective model for a routine from its own `options` array or the agent's
/// cached model option, matching `RoutinesManager::modelOf`.
pub(crate) fn resolve_routine_model(
    raw_options: Option<&[Value]>,
    model_option: Option<&ModelOptionInfo>,
) -> Option<String> {
    if let Some(options) = raw_options {
        if let Some(opt) = model_option
            && let Some(found) = options.iter().find_map(|item| {
                let obj = item.as_object()?;
                (obj.get("id").and_then(Value::as_str) == Some(opt.id.as_str()))
                    .then(|| obj.get("value").and_then(Value::as_str))
                    .flatten()
            })
        {
            return Some(found.to_owned());
        }
        if let Some(found) = options.iter().find_map(|item| {
            let obj = item.as_object()?;
            (obj.get("id").and_then(Value::as_str) == Some("model"))
                .then(|| obj.get("value").and_then(Value::as_str))
                .flatten()
        }) {
            return Some(found.to_owned());
        }
        if let Some(found) = options.iter().find_map(|item| {
            let val = item.as_object()?.get("value")?.as_str()?;
            is_provider_model_choice(val).then_some(val)
        }) {
            return Some(found.to_owned());
        }
    }
    model_option
        .map(|opt| opt.value.trim())
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

pub(crate) fn pause_view(pause: &LimitPause) -> Value {
    let used = if pause.state == "reached" {
        Value::Null
    } else {
        match pause.used_percent {
            Some(p) if p.is_finite() => json!(p.clamp(0.0, 100.0)),
            _ => Value::Null,
        }
    };
    json!({
        "agentId": pause.agent_id,
        "window": pause.window,
        "usedPercent": used,
        "resetsAt": pause.resets_at,
    })
}

pub(crate) fn hold_until(limit: &PlanLimit, since: i64) -> i64 {
    limit
        .resets_at
        .unwrap_or_else(|| since.saturating_add(PAUSE_WITHOUT_RESET_MS))
}

pub(crate) fn longest_hold<'a>(limits: &'a [PlanLimit], since: i64) -> Option<&'a PlanLimit> {
    let mut best: Option<&PlanLimit> = None;
    for limit in limits {
        if best.is_none_or(|cur| hold_until(limit, since) > hold_until(cur, since)) {
            best = Some(limit);
        }
    }
    best
}

pub(crate) fn pause_from_limit(
    agent_id: &str,
    model: Option<&str>,
    limit: &PlanLimit,
    since: i64,
) -> LimitPause {
    LimitPause {
        agent_id: agent_id.to_owned(),
        model: model.map(str::to_owned),
        window: limit.window.clone(),
        label: limit.label.clone(),
        used_percent: limit.used_percent,
        resets_at: limit.resets_at,
        state: limit.state.clone(),
        since,
        until: hold_until(limit, since),
    }
}

pub(crate) fn same_pause_window(a: &LimitPause, b: &PlanLimit, until: i64) -> bool {
    a.window == b.window
        && a.label == b.label
        && a.used_percent == b.used_percent
        && a.resets_at == b.resets_at
        && a.state == b.state
        && a.until == until
}

pub(crate) fn limits_stale(limits: &[PlanLimit], last_read_at: i64, now: i64) -> bool {
    let mut latest = last_read_at;
    for limit in limits {
        if limit.observed_at > latest {
            latest = limit.observed_at;
        }
    }
    now.saturating_sub(latest) > LIMITS_FRESH_MS
}

// ---------------------------------------------------------------------------
// Model-pool filtering & unattended limit selection (`src/shared/plan-limits.ts`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ModelFamily {
    Gemini,
    Claude,
    Gpt,
}

fn normalize_version_words(text: &str) -> Vec<String> {
    let mut normalized = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit()
            && i + 2 < bytes.len()
            && bytes[i + 1] == b'.'
            && bytes[i + 2] == b'0'
            && (i + 3 == bytes.len() || !bytes[i + 3].is_ascii_digit())
        {
            normalized.push(bytes[i] as char);
            i += 3;
            continue;
        }
        let ch = text[i..].chars().next().unwrap();
        normalized.push(ch);
        i += ch.len_utf8();
    }
    normalized
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn word_set(texts: &[&str]) -> HashSet<String> {
    let mut out = HashSet::new();
    for text in texts {
        for word in normalize_version_words(text) {
            out.insert(word);
        }
    }
    out
}

fn strip_effort_tokens(tokens: &[String]) -> Vec<String> {
    let mut end = tokens.len();
    while end > 0 && EFFORT_WORDS.contains(&tokens[end - 1].as_str()) {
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

fn matches_model_name(own: &HashSet<String>, name: &str) -> bool {
    let tokens = normalize_version_words(name);
    if tokens.is_empty() {
        return false;
    }
    if tokens.iter().all(|w| own.contains(w)) {
        return true;
    }
    let core = strip_effort_tokens(&tokens);
    core.len() < tokens.len() && core.iter().all(|w| own.contains(w))
}

fn model_families(tokens: &HashSet<String>) -> HashSet<ModelFamily> {
    let mut out = HashSet::new();
    if tokens.contains("gemini")
        || (tokens.contains("orchestrator")
            && ORCHESTRATOR_CODENAMES.iter().any(|c| tokens.contains(*c)))
    {
        out.insert(ModelFamily::Gemini);
    }
    if tokens.contains("claude")
        || tokens.contains("opus")
        || tokens.contains("sonnet")
        || tokens.contains("haiku")
        || tokens.contains("fable")
    {
        out.insert(ModelFamily::Claude);
    }
    if tokens.contains("gpt")
        || tokens.contains("chatgpt")
        || tokens.contains("openai")
        || tokens.contains("codex")
        || tokens.contains("o1")
        || tokens.contains("o3")
        || tokens.contains("o4")
        || tokens.iter().any(|w| {
            w.strip_prefix("gpt")
                .is_some_and(|rest| rest.bytes().next().is_some_and(|b| b.is_ascii_digit()))
        })
    {
        out.insert(ModelFamily::Gpt);
    }
    out
}

fn has_family_overlap(a: &HashSet<ModelFamily>, b: &HashSet<ModelFamily>) -> bool {
    !a.is_empty() && !b.is_empty() && a.iter().any(|f| b.contains(f))
}

pub(crate) fn is_resource_pack_limit(limit: &PlanLimit) -> bool {
    let w = limit.window.to_ascii_lowercase();
    w == "resource_pack"
        || w == "org_resource_pack"
        || w.starts_with("resource_pack_")
        || w.starts_with("org_resource_pack_")
        || w.ends_with(":resource_pack")
        || w.ends_with(":org_resource_pack")
}

fn window_scope(limit: &PlanLimit) -> Option<String> {
    if let Some((_, scope)) = limit.label.rsplit_once(" · ") {
        let trimmed = scope.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let w = limit.window.as_str();
    for prefix in ["five_hour_", "seven_day_", "daily_", "monthly_", "weekly_"] {
        if let Some(rest) = w.strip_prefix(prefix) {
            let trimmed = rest.trim();
            if !trimmed.is_empty()
                && !matches!(
                    trimmed,
                    "oauth_apps" | "extra" | "all" | "global" | "total" | "usage"
                )
            {
                return Some(trimmed.replace('_', " "));
            }
        }
    }
    None
}

fn scope_branches(scope: &str) -> Vec<Vec<String>> {
    let stripped = strip_trailing_models_word(scope);
    let mut parts = Vec::new();
    for piece in stripped.split([',', '/', '&']) {
        for sub in split_conjunction_words(piece) {
            let words = normalize_version_words(strip_trailing_models_word(&sub));
            if !words.is_empty() {
                parts.push(words);
            }
        }
    }
    parts
}

fn strip_trailing_models_word(s: &str) -> &str {
    let trimmed = s.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.ends_with(" models") {
        trimmed[..trimmed.len() - 7].trim()
    } else if lower.ends_with(" model") {
        trimmed[..trimmed.len() - 6].trim()
    } else {
        trimmed
    }
}

fn is_model_pool_scope(scope: &str) -> bool {
    let lower = scope.trim().to_ascii_lowercase();
    lower.ends_with(" models") || lower.ends_with(" model")
}

fn split_conjunction_words(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    for token in s.split_whitespace() {
        if token.eq_ignore_ascii_case("and") || token.eq_ignore_ascii_case("or") {
            if !cur.is_empty() {
                out.push(cur.join(" "));
                cur.clear();
            }
        } else {
            cur.push(token);
        }
    }
    if !cur.is_empty() {
        out.push(cur.join(" "));
    }
    out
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

fn matches_scope_branches(own: &HashSet<String>, branches: &[Vec<String>]) -> bool {
    branches
        .iter()
        .any(|branch| !branch.is_empty() && branch.iter().all(|w| own.contains(w)))
}

fn model_outside_plan(model_option: Option<&ModelOptionInfo>, chosen: &str) -> bool {
    let Some(opt) = model_option else {
        return false;
    };
    let Some(choice) = opt.choices.iter().find(|c| c.value == chosen) else {
        return false;
    };
    let Some(desc) = choice.description.as_deref() else {
        return false;
    };
    desc.split(['\n', '|', ',', ';', '(', ')', '\u{00b7}', '\u{2022}'])
        .any(|part| part.trim().eq_ignore_ascii_case("free"))
}

fn limits_for_model<'a>(
    limits: &'a [PlanLimit],
    model_option: Option<&ModelOptionInfo>,
    chosen_model: Option<&str>,
) -> Vec<&'a PlanLimit> {
    let raw_value = chosen_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            model_option
                .map(|opt| opt.value.trim())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("");

    let mut known_texts: Vec<&str> = Vec::new();
    if !raw_value.is_empty() {
        known_texts.push(raw_value);
    }
    if let Some(opt) = model_option {
        for ch in &opt.choices {
            known_texts.push(&ch.value);
            known_texts.push(&ch.name);
            if let Some(mid) = ch.model_id.as_deref() {
                known_texts.push(mid);
            }
        }
    }
    let known = word_set(&known_texts);

    if raw_value.is_empty() {
        return limits
            .iter()
            .filter(|limit| {
                if !limit.models.is_empty() {
                    return false;
                }
                let Some(scope) = window_scope(limit) else {
                    return true;
                };
                let branches = scope_branches(&scope);
                let families = model_families(&word_set(&[&scope]));
                let scope_known = !branches.is_empty()
                    && branches.iter().any(|b| b.iter().all(|w| known.contains(w)));
                !(!families.is_empty() || scope_known || is_model_pool_scope(&scope))
            })
            .collect();
    }

    let current = model_option.and_then(|opt| {
        opt.choices
            .iter()
            .find(|c| c.value == raw_value)
            .or_else(|| {
                opt.choices
                    .iter()
                    .find(|c| c.model_id.as_deref() == Some(raw_value))
            })
    });
    let mut own_texts: Vec<&str> = vec![raw_value];
    if let Some(ch) = current {
        own_texts.push(&ch.value);
        own_texts.push(&ch.name);
        if let Some(mid) = ch.model_id.as_deref() {
            own_texts.push(mid);
        }
    }
    let mut own = word_set(&own_texts);
    if model_families(&own).is_empty()
        && let Some(desc) = current.and_then(|c| c.description.as_deref())
    {
        for w in normalize_version_words(desc) {
            own.insert(w);
        }
    }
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
            let scope = window_scope(limit);
            let branches = scope.as_deref().map(scope_branches).unwrap_or_default();
            let mut fam_texts: Vec<&str> = limit.models.iter().map(String::as_str).collect();
            if let Some(sc) = scope.as_deref() {
                fam_texts.push(sc);
            }
            let families = model_families(&word_set(&fam_texts));
            let pool_families = family_pool_families(&branches);
            let scope_known = !branches.is_empty()
                && branches.iter().any(|b| b.iter().all(|w| known.contains(w)));
            let is_pool_scope = scope.as_deref().is_some_and(is_model_pool_scope);
            let is_grouped = !limit.models.is_empty();
            let is_scoped = is_grouped
                || (scope.is_some() && (!families.is_empty() || scope_known || is_pool_scope));
            let exact_model = is_grouped
                && limit
                    .models
                    .iter()
                    .any(|name| matches_model_name(&own, name));
            let exact_scope = !branches.is_empty() && matches_scope_branches(&own, &branches);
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
            e.exact_scope || e.family_pool
        })
        .map(|e| e.limit)
        .collect()
}

fn limits_holding_model<'a>(
    limits: &'a [PlanLimit],
    model_option: Option<&ModelOptionInfo>,
    chosen_model: Option<&str>,
) -> Vec<&'a PlanLimit> {
    let applicable = limits_for_model(limits, model_option, chosen_model);
    let effective = chosen_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            model_option
                .map(|o| o.value.trim())
                .filter(|s| !s.is_empty())
        });
    let Some(chosen) = effective else {
        return applicable;
    };
    if !model_outside_plan(model_option, chosen) {
        return applicable;
    }
    let empty_opt = model_option.map(|o| ModelOptionInfo {
        id: o.id.clone(),
        value: String::new(),
        choices: o.choices.clone(),
    });
    let plan_wide_windows: HashSet<&str> = limits_for_model(limits, empty_opt.as_ref(), None)
        .into_iter()
        .map(|l| l.window.as_str())
        .collect();
    applicable
        .into_iter()
        .filter(|l| !plan_wide_windows.contains(l.window.as_str()))
        .collect()
}

pub(crate) fn is_limit_exhausted(limit: &PlanLimit, now: i64) -> bool {
    if limit.extra_usage {
        return false;
    }
    if limit.resets_at.is_some_and(|r| r <= now) {
        return false;
    }
    if limit.state == "reached" {
        return true;
    }
    limit
        .used_percent
        .is_some_and(|p| p.is_finite() && (p.round() as i64) >= 100)
}

fn has_active_capacity(limit: &PlanLimit) -> bool {
    if limit.extra_usage || limit.state == "reached" {
        return false;
    }
    match limit.used_percent {
        None => true,
        Some(p) => (p.round() as i64) < 100,
    }
}

fn resets_sort_key(limit: &PlanLimit) -> i64 {
    limit.resets_at.unwrap_or(i64::MAX)
}

fn used_rounded(limit: &PlanLimit) -> i64 {
    limit
        .used_percent
        .filter(|p| p.is_finite())
        .map_or(-1, |p| p.round() as i64)
}

/// Returns the windows that hold unattended work (routines) back on `model` at `now`,
/// matching `src/shared/plan-limits.ts::unattendedLimits`.
pub(crate) fn unattended_limits(
    limits: &[PlanLimit],
    model_option: Option<&ModelOptionInfo>,
    model: Option<&str>,
    now: i64,
) -> Vec<PlanLimit> {
    let eligible: Vec<PlanLimit> = limits.iter().filter(|l| !l.extra_usage).cloned().collect();
    let current: Vec<&PlanLimit> = limits_holding_model(&eligible, model_option, model)
        .into_iter()
        .filter(|l| l.resets_at.is_none_or(|r| r > now))
        .collect();
    if current.is_empty() {
        return Vec::new();
    }

    let any_has_capacity = current.iter().any(|l| has_active_capacity(l));
    let has_active_non_pack = current
        .iter()
        .any(|l| !is_resource_pack_limit(l) && has_active_capacity(l));

    let mut blocking_reached: Vec<&PlanLimit> = current
        .iter()
        .copied()
        .filter(|l| is_limit_exhausted(l, now) && (!is_resource_pack_limit(l) || !any_has_capacity))
        .collect();
    blocking_reached.sort_by(|a, b| {
        is_resource_pack_limit(a)
            .cmp(&is_resource_pack_limit(b))
            .then_with(|| resets_sort_key(b).cmp(&resets_sort_key(a)))
    });

    let first = if let Some(reached) = blocking_reached.first().copied() {
        reached
    } else {
        let mut near: Vec<&PlanLimit> = current
            .iter()
            .copied()
            .filter(|l| {
                !l.extra_usage
                    && (!is_resource_pack_limit(l)
                        || (!has_active_non_pack && has_active_capacity(l)))
                    && used_rounded(l) >= NEAR_PERCENT
            })
            .collect();
        near.sort_by(|a, b| {
            used_rounded(b)
                .cmp(&used_rounded(a))
                .then_with(|| resets_sort_key(b).cmp(&resets_sort_key(a)))
        });
        let Some(first_near) = near.first().copied() else {
            return Vec::new();
        };
        first_near
    };

    let first_is_pack = is_resource_pack_limit(first);
    let mut out = vec![first.clone()];
    for limit in current {
        if std::ptr::eq(limit, first) {
            continue;
        }
        if is_resource_pack_limit(limit) == first_is_pack
            && (is_limit_exhausted(limit, now) || used_rounded(limit) >= NEAR_PERCENT)
        {
            out.push(limit.clone());
        }
    }
    out
}
