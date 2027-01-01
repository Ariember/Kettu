//! Cached agent gateway model lists and policy/tick mutations (`agentPage` ops
//! `gateway`, `readGateway`, `refreshGateway`, `gatewayTicks`, `gatewayPolicy`).
//!
//! Reads and atomically updates `<profile>/state/agent-gateways.json` without
//! performing external network fetches.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::settings::persist::{REQUEST_FAILED, write_file_atomic};
use crate::desktop::settings::service::read_state_json;

use super::state::{check_allowed_fields, format_context_tokens, now_ms, safe_text};

const GATEWAYS_FILE: &str = "agent-gateways.json";
const SMALL_CATALOG_MODELS: usize = 30;
const FRESH_MS: i64 = 30_000;
const MAX_TICK_IDS: usize = 10_000;

const PROVIDER_NEW_MODELS: &[&str] = &["all", "series", "none"];

const MAKERS: &[(&str, &str)] = &[
    ("claude", "Anthropic"),
    ("openai", "OpenAI"),
    ("gemini", "Google"),
    ("deepseek", "DeepSeek"),
    ("kimi", "Kimi"),
    ("zhipu", "Z.AI"),
    ("qwen", "Qwen"),
    ("minimax", "MiniMax"),
    ("grok", "xAI"),
    ("mistral", "Mistral"),
];

pub(super) fn handle_read_gateway(
    profile: &Path,
    agent_id: &str,
    op: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    check_allowed_fields(data, &["action", "agentId", "op"])?;

    let doc = load_gateways_doc(profile)?;
    let entry = doc
        .as_ref()
        .and_then(|root| root.get("agents"))
        .and_then(|agents| agents.get(agent_id))
        .and_then(Value::as_object);

    // Offline service never issues network requests: report `refreshFailed: true`
    // whenever a live refresh was required (forced or cache is absent/stale).
    let refresh_failed = match op {
        "readGateway" => false,
        "refreshGateway" => true,
        _ => {
            let checked_at = entry
                .and_then(|e| e.get("checkedAt"))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.trunc() as i64);
            match checked_at {
                Some(ts) => {
                    let since = now_ms().saturating_sub(ts);
                    !(0..FRESH_MS).contains(&since)
                }
                None => true,
            }
        }
    };

    let (new_models, models) = project_gateway_entry(entry);
    Ok((
        json!({
            "agentId": agent_id,
            "newModels": new_models,
            "models": models,
            "refreshFailed": refresh_failed,
        }),
        None,
    ))
}

pub(super) fn handle_gateway_ticks(
    profile: &Path,
    agent_id: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    check_allowed_fields(data, &["action", "agentId", "op", "ids", "enabled"])?;
    let ids = checked_unique_ids(data.get("ids"), MAX_TICK_IDS)?;
    let enabled = data
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;

    let mut doc = match load_gateways_doc(profile)? {
        Some(v) => v,
        None => {
            return Ok((
                json!({
                    "agentId": agent_id,
                    "newModels": "all",
                    "models": [],
                }),
                None,
            ));
        }
    };

    let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut changed = false;

    if let Some(entry) = doc
        .as_object_mut()
        .and_then(|root| root.get_mut("agents"))
        .and_then(Value::as_object_mut)
        .and_then(|agents| agents.get_mut(agent_id))
        .and_then(Value::as_object_mut)
    {
        if let Some(models_arr) = entry.get_mut("models").and_then(Value::as_array_mut) {
            for model in models_arr {
                if let Some(mobj) = model.as_object_mut()
                    && let Some(mid) = mobj.get("id").and_then(Value::as_str)
                    && id_set.contains(mid)
                {
                    mobj.insert("enabled".to_owned(), Value::Bool(enabled));
                }
            }
        }
        entry.insert("picked".to_owned(), Value::Bool(true));

        let mut next_unticked: Vec<String> = entry
            .get("unticked")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .filter(|id| !id_set.contains(*id))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if !enabled {
            for id in &ids {
                if !next_unticked.contains(id) {
                    next_unticked.push(id.clone());
                }
            }
        }
        if next_unticked.is_empty() {
            entry.remove("unticked");
        } else {
            entry.insert(
                "unticked".to_owned(),
                Value::Array(next_unticked.into_iter().map(Value::String).collect()),
            );
        }
        changed = true;
    }

    if changed {
        persist_gateways_doc(profile, &doc)?;
    }

    let entry = doc
        .get("agents")
        .and_then(|agents| agents.get(agent_id))
        .and_then(Value::as_object);
    let (new_models, models) = project_gateway_entry(entry);
    Ok((
        json!({
            "agentId": agent_id,
            "newModels": new_models,
            "models": models,
        }),
        None,
    ))
}

pub(super) fn handle_gateway_policy(
    profile: &Path,
    agent_id: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    check_allowed_fields(data, &["action", "agentId", "op", "newModels"])?;
    let policy = data
        .get("newModels")
        .and_then(Value::as_str)
        .filter(|p| PROVIDER_NEW_MODELS.contains(p))
        .ok_or("invalid_request")?;

    let mut doc = match load_gateways_doc(profile)? {
        Some(v) => v,
        None => {
            return Ok((
                json!({
                    "agentId": agent_id,
                    "newModels": "all",
                    "models": [],
                }),
                None,
            ));
        }
    };

    let mut changed = false;
    if let Some(entry) = doc
        .as_object_mut()
        .and_then(|root| root.get_mut("agents"))
        .and_then(Value::as_object_mut)
        .and_then(|agents| agents.get_mut(agent_id))
        .and_then(Value::as_object_mut)
    {
        entry.insert("newModels".to_owned(), Value::String(policy.to_owned()));
        changed = true;
    }

    if changed {
        persist_gateways_doc(profile, &doc)?;
    }

    let entry = doc
        .get("agents")
        .and_then(|agents| agents.get(agent_id))
        .and_then(Value::as_object);
    let (new_models, models) = project_gateway_entry(entry);
    Ok((
        json!({
            "agentId": agent_id,
            "newModels": new_models,
            "models": models,
        }),
        None,
    ))
}

pub(super) fn checked_unique_ids(
    raw: Option<&Value>,
    max: usize,
) -> Result<Vec<String>, &'static str> {
    let arr = raw.and_then(Value::as_array).ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > max {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(arr.len());
    let mut seen = HashSet::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or("invalid_request")?;
        if s.is_empty() || safe_text(s, 512).as_deref() != Some(s) || !seen.insert(s) {
            return Err("invalid_request");
        }
        out.push(s.to_owned());
    }
    Ok(out)
}

fn load_gateways_doc(profile: &Path) -> Result<Option<Value>, &'static str> {
    let Some(doc) = read_state_json(profile, GATEWAYS_FILE)? else {
        return Ok(None);
    };
    let Some(obj) = doc.as_object() else {
        return Err(REQUEST_FAILED);
    };
    if obj.get("version").and_then(Value::as_u64) != Some(1)
        || !obj.get("agents").is_some_and(Value::is_object)
    {
        return Err(REQUEST_FAILED);
    }
    Ok(Some(doc))
}

fn persist_gateways_doc(profile: &Path, doc: &Value) -> Result<(), &'static str> {
    let mut text = serde_json::to_string(doc).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    let target = profile.join("state").join(GATEWAYS_FILE);
    write_file_atomic(&target, text.as_bytes())
}

struct WireGatewayModel {
    id: String,
    name: String,
    maker: String,
    enabled: bool,
    context: String,
}

fn project_gateway_entry(entry: Option<&Map<String, Value>>) -> (&'static str, Vec<Value>) {
    let Some(entry) = entry else {
        return ("all", Vec::new());
    };
    let raw_models = entry
        .get("models")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let chosen_policy = entry
        .get("newModels")
        .and_then(Value::as_str)
        .and_then(|s| PROVIDER_NEW_MODELS.iter().copied().find(|&p| p == s));

    let mut listed_count = 0usize;
    let mut all_ticked = true;
    let mut totals: HashMap<String, usize> = HashMap::new();
    let mut models: Vec<WireGatewayModel> = Vec::new();

    for raw in raw_models {
        let Some(mobj) = raw.as_object() else {
            continue;
        };
        if mobj.get("missingUpstream").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(id) = mobj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let enabled = mobj
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        listed_count += 1;
        if !enabled {
            all_ticked = false;
        }
        if id.is_empty() || safe_text(id, 512).as_deref() != Some(id) {
            continue;
        }
        let name = mobj
            .get("name")
            .and_then(Value::as_str)
            .and_then(|s| safe_text(s, 256))
            .unwrap_or_else(|| id.to_owned());
        let maker = model_maker(id, &name);
        *totals.entry(maker.clone()).or_insert(0) += 1;
        let context_filled = mobj
            .get("contextFilled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let ctx_tokens = if context_filled {
            0
        } else {
            mobj.get("contextWindow")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v.round() as u64)
                .unwrap_or(0)
        };
        models.push(WireGatewayModel {
            id: id.to_owned(),
            name,
            maker,
            enabled,
            context: format_context_tokens(ctx_tokens),
        });
    }

    let policy = chosen_policy.unwrap_or_else(|| {
        if listed_count <= SMALL_CATALOG_MODELS || (listed_count > 0 && all_ticked) {
            "all"
        } else {
            "series"
        }
    });

    let rank = |maker: &str| -> usize {
        if let Some(pos) = MAKERS.iter().position(|(_, title)| *title == maker) {
            pos
        } else if !maker.is_empty() {
            MAKERS.len()
        } else {
            MAKERS.len() + 1
        }
    };

    models.sort_by(|a, b| {
        rank(&a.maker)
            .cmp(&rank(&b.maker))
            .then_with(|| {
                totals
                    .get(&b.maker)
                    .copied()
                    .unwrap_or(0)
                    .cmp(&totals.get(&a.maker).copied().unwrap_or(0))
            })
            .then_with(|| a.maker.cmp(&b.maker))
    });

    let wire = models
        .into_iter()
        .map(|m| {
            json!({
                "id": m.id,
                "name": m.name,
                "maker": m.maker,
                "enabled": m.enabled,
                "context": m.context,
            })
        })
        .collect();

    (policy, wire)
}

fn model_maker(id: &str, name: &str) -> String {
    let Some(brand) = match_model_vendor(id, name) else {
        return String::new();
    };
    MAKERS
        .iter()
        .find(|(key, _)| *key == brand)
        .map(|(_, title)| (*title).to_owned())
        .unwrap_or_else(|| brand.to_owned())
}

fn match_model_vendor(value: &str, name: &str) -> Option<&'static str> {
    let bare = bare_model_id(value);
    if let Some(hit) = match_vendor_pattern(bare) {
        return Some(hit);
    }
    let base_name = base_model_name(name);
    if let Some(hit) = match_vendor_pattern(base_name) {
        return Some(hit);
    }
    match_namespace_prefix(value)
}

fn bare_model_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    match trimmed.rfind('/') {
        Some(idx) => &trimmed[idx + 1..],
        None => trimmed,
    }
}

fn base_model_name(name: &str) -> &str {
    let prefix = name.split(['(', '\u{00b7}']).next().unwrap_or(name).trim();
    bare_model_id(prefix)
}

fn match_namespace_prefix(raw: &str) -> Option<&'static str> {
    let parts: Vec<&str> = raw
        .trim()
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    for segment in parts[..parts.len() - 1].iter().rev() {
        let hit = match segment.to_ascii_lowercase().as_str() {
            "anthropic" | "claude" => Some("claude"),
            "deepseek" => Some("deepseek"),
            "google" | "gemini" => Some("gemini"),
            "moonshot" | "moonshotai" | "kimi" => Some("kimi"),
            "zhipu" | "zhipuai" | "glm" => Some("zhipu"),
            "xai" | "x-ai" | "grok" => Some("grok"),
            "minimax" => Some("minimax"),
            "qwen" => Some("qwen"),
            "mistral" | "mistralai" => Some("mistral"),
            "muse" => Some("muse"),
            "openai" => Some("openai"),
            "xiaomi" | "mimo" => Some("xiaomi"),
            "nvidia" => Some("nvidia"),
            "tencent" | "hunyuan" => Some("tencent"),
            "recursive" | "recursivesi" => Some("recursive"),
            "subquadratic" | "subq" => Some("subquadratic"),
            _ => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    None
}

fn has_word(lower: &str, needle: &str) -> bool {
    let bytes = lower.as_bytes();
    let nlen = needle.len();
    let mut start = 0;
    while let Some(pos) = lower[start..].find(needle) {
        let idx = start + pos;
        let left_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right_idx = idx + nlen;
        let right_ok = right_idx == bytes.len() || !bytes[right_idx].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn match_vendor_pattern(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("claude")
        || has_word(&lower, "fable")
        || has_word(&lower, "opus")
        || has_word(&lower, "sonnet")
        || has_word(&lower, "haiku")
    {
        return Some("claude");
    }
    if lower.contains("deepseek") {
        return Some("deepseek");
    }
    if lower.contains("gemini")
        || lower.contains("gemma")
        || lower.contains("learnlm")
        || lower.contains("imagen")
        || has_word(&lower, "veo")
    {
        return Some("gemini");
    }
    if lower.contains("kimi") || lower.contains("moonshot") {
        return Some("kimi");
    }
    if lower.contains("zhipu")
        || has_word(&lower, "glm")
        || lower.starts_with("glm-")
        || (lower.starts_with("glm") && lower.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
    {
        return Some("zhipu");
    }
    if lower.contains("grok") {
        return Some("grok");
    }
    if lower.contains("minimax") {
        return Some("minimax");
    }
    if lower.contains("qwen") {
        return Some("qwen");
    }
    if lower.contains("mistral")
        || lower.contains("devstral")
        || lower.contains("codestral")
        || lower.contains("magistral")
    {
        return Some("mistral");
    }
    if has_word(&lower, "muse") {
        return Some("muse");
    }
    if has_word(&lower, "xiaomi") || has_word(&lower, "mimo") || lower.starts_with("mimo-") {
        return Some("xiaomi");
    }
    if has_word(&lower, "nvidia") || lower.contains("nemotron") {
        return Some("nvidia");
    }
    if has_word(&lower, "tencent") || lower.contains("hunyuan") {
        return Some("tencent");
    }
    if has_word(&lower, "recursive") || has_word(&lower, "recursivesi") {
        return Some("recursive");
    }
    if has_word(&lower, "subquadratic") || has_word(&lower, "subq") {
        return Some("subquadratic");
    }
    if lower.contains("gpt")
        || lower.contains("openai")
        || lower.contains("codex")
        || has_word(&lower, "o1")
        || has_word(&lower, "o3")
        || has_word(&lower, "o4")
        || has_word(&lower, "astra")
        || has_word(&lower, "sol")
        || has_word(&lower, "terra")
        || has_word(&lower, "luna")
    {
        return Some("openai");
    }
    None
}
