//! Agent model catalog, role model lines, light-task model picker, pin edits,
//! and account verification link launch (`agentLightModels`, `agentPage`).
//!
//! Mirrors `native/desktop/preview/live-settings-agents.ts`,
//! `src/shared/provider-model-display.ts`, `src/shared/model-line.ts`,
//! `src/shared/at-limit.ts`, and `src/agent-host/side-chat.ts` without
//! spawning agent CLIs or contacting external hosts.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::process::{Command, Stdio};

use reqwest::Url;
use serde_json::{Map, Value, json};

use crate::desktop::agents;
use crate::desktop::agents::catalog::{
    MAX_PINNED_MODELS, find_harness, harness_of, is_full_access_mode, is_start_mode,
    is_trackable_builtin_agent, is_unrestricted_sandbox_mode, is_valid_agy_model_id,
};
use crate::desktop::settings::persist::{REQUEST_FAILED, write_file_atomic};
use crate::desktop::settings::service::read_state_json;

use super::gateway::checked_unique_ids;
use super::state::{
    AgentInventory, AgentProviderConfig, CachedAgentOptions, CachedAgentRecord, CachedLimit,
    PROVIDER_PROTOCOLS, ProviderModelRecord, ProviderRecord, RichConfigOption, RichOptionChoice,
    check_allowed_fields, compare_versions, decode_provider_model_choice,
    encode_provider_model_choice, format_context_tokens, is_bidi_char, is_kettu_managed_choice,
    load_agent_options, load_agent_providers, load_agent_updates, load_agents_state,
    load_providers, now_ms, safe_text, valid_wire_id,
};

const AGY_CLEAN_MIN_VERSION: &str = "1.5.19";
const GOOGLE_SECURITY_URL: &str = "https://myaccount.google.com/security";
const GOOGLE_ALERTS_URL: &str = "https://support.google.com/accounts?p=al_alert";
const MAX_BROWSER_URL_CHARS: usize = 16_384;
const MAX_ROLE_QUERIES: usize = 4096;
const MAX_ROLE_FIELD_CHARS: usize = 1024;
const OPTIONS_FILE: &str = "agent-options.json";

const PRIVATE_HOST_SUFFIXES: &[&str] = &[
    "localhost",
    "local",
    "internal",
    "localdomain",
    "home.arpa",
    "in-addr.arpa",
    "ip6.arpa",
];

pub(super) fn handle_light_models(
    profile: &Path,
    raw: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 2 || !data.get("read").is_some_and(Value::is_boolean) {
        return Err("invalid_request");
    }

    let inventory = AgentInventory::load(raw)?;
    let agents_state = load_agents_state(profile)?;
    let options_map = load_agent_options(profile)?;
    let agent_providers = load_agent_providers(profile)?;
    let providers = load_providers(profile)?;
    let updates = load_agent_updates(profile)?;

    let installed_states: HashMap<String, String> =
        agents::overview(profile, &inventory.raw_with_agents)
            .and_then(|ov| ov.get("agents").and_then(Value::as_array).cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|item| {
                        let id = item.get("id")?.as_str()?.to_owned();
                        let state = item.get("state")?.as_str()?.to_owned();
                        Some((id, state))
                    })
                    .collect()
            })
            .unwrap_or_default();

    let by_provider: HashMap<&str, &ProviderRecord> =
        providers.iter().map(|p| (p.id.as_str(), p)).collect();

    let mut out = Vec::new();
    for id in inventory.active_ids_sorted() {
        if inventory.is_disabled(&id) || !is_trackable_builtin_agent(&id) {
            continue;
        }
        let harness_id = harness_of(&id);
        let version = agents_state
            .get(&id)
            .and_then(|a| a.version.as_deref())
            .or_else(|| {
                updates
                    .get(harness_id)
                    .and_then(|u| u.cli_version.as_deref().or(u.ran.as_deref()))
            });
        if !answers_for_others(&id, version) {
            continue;
        }
        let is_missing_disk = installed_states.get(&id).is_some_and(|s| s == "missing");
        let has_cache = agents_state.contains_key(&id) || options_map.contains_key(&id);
        if is_missing_disk && !has_cache {
            continue;
        }

        let entry = options_map.get(&id);
        let cfg = agent_providers.get(&id);
        let supports_providers =
            find_harness(harness_id).is_some_and(|spec| spec.supports_model_providers);
        let official_disabled = supports_providers && cfg.is_some_and(|c| c.official_disabled);

        let mut models: Vec<LightModelItem> = Vec::new();
        let mut failed = false;

        if !official_disabled && let Some(opt) = own_model_option(entry) {
            let filtered: Vec<&RichOptionChoice> = opt
                .choices
                .iter()
                .filter(|c| c.shown_as.is_none() && !is_kettu_managed_choice(&c.value))
                .collect();
            match select_model_choices(&id, opt, &filtered) {
                Some(choices) => {
                    let group_map: HashMap<&str, Option<String>> = filtered
                        .iter()
                        .map(|c| {
                            (
                                c.value.as_str(),
                                c.group.as_deref().and_then(|g| safe_text(g, 128)),
                            )
                        })
                        .collect();
                    for (cid, cname) in choices {
                        let group = group_map.get(cid.as_str()).cloned().flatten();
                        models.push(LightModelItem {
                            id: cid,
                            name: cname,
                            group,
                            provider: false,
                            upstream: None,
                            aliases: Vec::new(),
                        });
                    }
                }
                None => failed = true,
            }
        }

        if supports_providers && let Some(cfg) = cfg {
            for binding in &cfg.bindings {
                let Some(provider) = by_provider.get(binding.provider_id.as_str()).copied() else {
                    continue;
                };
                if provider.disabled
                    || !provider_route_available(harness_id, provider, binding.convert, None, &[])
                {
                    continue;
                }
                let offered = offered_provider_models(provider);
                if provider_models_cleared(provider, &offered) {
                    continue;
                }
                let ids: Vec<&str> = if !offered.is_empty() {
                    offered.iter().map(|m| m.id.as_str()).collect()
                } else if let Some(main) = binding.main_model.as_deref() {
                    vec![main]
                } else {
                    Vec::new()
                };
                let by_model: HashMap<&str, &ProviderModelRecord> =
                    offered.iter().map(|m| (m.id.as_str(), *m)).collect();
                for mid in ids {
                    let mrec = by_model.get(mid).copied();
                    let protos = mrec.map(|m| m.protocols.as_slice()).unwrap_or(&[]);
                    if !provider_route_available(
                        harness_id,
                        provider,
                        binding.convert,
                        Some(mid),
                        protos,
                    ) {
                        continue;
                    }
                    let encoded = encode_provider_model_choice(&provider.id, mid);
                    if safe_text(&encoded, 1024).as_deref() != Some(encoded.as_str()) {
                        continue;
                    }
                    let name = mrec
                        .and_then(|m| m.name.as_deref())
                        .and_then(|s| safe_text(s, 256))
                        .unwrap_or_else(|| mid.to_owned());
                    let group = safe_text(&provider.name, 128);
                    models.push(LightModelItem {
                        id: encoded,
                        name,
                        group,
                        provider: true,
                        upstream: None,
                        aliases: Vec::new(),
                    });
                }
            }
        }

        let rows = build_agent_model_rows(
            &id,
            harness_id,
            agents_state.get(&id),
            entry,
            cfg,
            &providers,
        );
        let row_map: HashMap<&str, &ModelRow> =
            rows.rows.iter().map(|r| (r.id.as_str(), r)).collect();
        let mut reverse_aliases: HashMap<&str, Vec<String>> = HashMap::new();
        for (alias, shown) in &rows.aliases {
            reverse_aliases
                .entry(shown.as_str())
                .or_default()
                .push(alias.clone());
        }

        let wire_models: Vec<Value> = models
            .into_iter()
            .map(|mut item| {
                if let Some(row) = row_map.get(item.id.as_str()) {
                    if !row.source.is_empty() {
                        item.group = Some(row.source.clone());
                    }
                    if !row.upstream.is_empty() {
                        item.upstream = Some(row.upstream.clone());
                    }
                }
                if let Some(saved) = reverse_aliases.get(item.id.as_str()) {
                    item.aliases = saved.clone();
                }
                let mut obj = Map::new();
                obj.insert("id".to_owned(), Value::String(item.id));
                obj.insert("name".to_owned(), Value::String(item.name));
                obj.insert(
                    "group".to_owned(),
                    item.group.map_or(Value::Null, Value::String),
                );
                obj.insert("provider".to_owned(), Value::Bool(item.provider));
                if let Some(upstream) = item.upstream {
                    obj.insert("upstream".to_owned(), Value::String(upstream));
                }
                if !item.aliases.is_empty() {
                    obj.insert(
                        "aliases".to_owned(),
                        Value::Array(item.aliases.into_iter().map(Value::String).collect()),
                    );
                }
                Value::Object(obj)
            })
            .collect();

        out.push(json!({
            "id": id,
            "models": wire_models,
            "failed": failed,
        }));
    }

    Ok((Value::Array(out), None))
}

pub(super) fn handle_role_models(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    check_allowed_fields(data, &["action", "op", "roles"])?;
    let raw_roles = data
        .get("roles")
        .and_then(Value::as_array)
        .ok_or("invalid_request")?;
    if raw_roles.len() > MAX_ROLE_QUERIES {
        return Err("invalid_request");
    }

    let mut queries: Vec<(&str, &str, &str)> = Vec::with_capacity(raw_roles.len());
    for entry in raw_roles {
        let tuple = entry.as_array().ok_or("invalid_request")?;
        if tuple.len() != 3 {
            return Err("invalid_request");
        }
        let agent = tuple[0].as_str().ok_or("invalid_request")?;
        let model = tuple[1].as_str().ok_or("invalid_request")?;
        let effort = tuple[2].as_str().ok_or("invalid_request")?;
        if [agent, model, effort]
            .iter()
            .any(|v| v.encode_utf16().count() > MAX_ROLE_FIELD_CHARS)
        {
            return Err("invalid_request");
        }
        queries.push((agent, model, effort));
    }

    let inventory = AgentInventory::load(raw)?;
    let agents_state = load_agents_state(profile)?;
    let options_map = load_agent_options(profile)?;
    let agent_providers = load_agent_providers(profile)?;
    let providers = load_providers(profile)?;

    let line = read_model_line(
        snapshot
            .pointer("/appearance/modelLine")
            .or_else(|| raw.pointer("/appearance/modelLine")),
    );
    let shown_parts = shown_model_parts(&line);
    let mut cache: HashMap<String, AgentModelTable> = HashMap::new();

    let mut out = Vec::with_capacity(queries.len());
    for (agent, model, effort) in queries {
        if model.is_empty() {
            out.push(Value::Null);
            continue;
        }
        if inventory.registered.contains_key(agent) && !cache.contains_key(agent) {
            let table = build_agent_model_rows(
                agent,
                harness_of(agent),
                agents_state.get(agent),
                options_map.get(agent),
                agent_providers.get(agent),
                &providers,
            );
            cache.insert(agent.to_owned(), table);
        }
        let table = cache.get(agent);
        let value = table
            .and_then(|t| t.aliases.get(model).map(String::as_str))
            .unwrap_or(model);
        let row = table.and_then(|t| t.rows.iter().find(|r| r.id.as_str() == value));
        let decoded = decode_provider_model_choice(model);
        let provider = decoded.and_then(|(pid, _)| providers.iter().find(|p| p.id == pid));
        let record = decoded
            .and_then(|(_, mid)| provider.and_then(|p| p.models.iter().find(|m| m.id == mid)));

        let name = row
            .map(|r| r.name.clone())
            .or_else(|| {
                record
                    .and_then(|m| m.name.as_deref())
                    .and_then(|s| safe_text(s, 256))
            })
            .or_else(|| decoded.map(|(_, mid)| mid.to_owned()))
            .unwrap_or_else(|| model.to_owned());

        let origin = row
            .map(|r| r.named_source.clone())
            .or_else(|| provider.and_then(|p| safe_text(&p.name, 128)))
            .unwrap_or_default();
        let upstream = row.map(|r| r.upstream.clone()).unwrap_or_default();

        let source = if line.source_full {
            match (origin.is_empty(), upstream.is_empty()) {
                (false, false) => format!("{origin} \u{00b7} {upstream}"),
                (false, true) => origin,
                (true, false) => upstream,
                (true, true) => String::new(),
            }
        } else if !upstream.is_empty() {
            upstream
        } else {
            origin
        };

        let mut active: Vec<(&str, &str)> = Vec::new();
        for &part in &shown_parts {
            let word = match part {
                "model" => name.as_str(),
                "effort" => effort,
                "source" => source.as_str(),
                _ => "",
            };
            if !word.is_empty() {
                active.push((part, word));
            }
        }
        let mut label = String::new();
        for (idx, (part, word)) in active.iter().enumerate() {
            if idx > 0 {
                let prev_part = active[idx - 1].0;
                if *part == "source" || prev_part == "source" {
                    label.push_str(" \u{00b7} ");
                } else {
                    label.push(' ');
                }
            }
            label.push_str(word);
        }

        out.push(safe_text(&label, 768).map_or(Value::Null, Value::String));
    }

    Ok((Value::Array(out), None))
}

pub(super) fn handle_agent_models(
    profile: &Path,
    raw: &Value,
    agent_id: &str,
    op: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    check_allowed_fields(data, &["action", "agentId", "op"])?;

    let inventory = AgentInventory::load(raw)?;
    if !inventory.registered.contains_key(agent_id) {
        return Err("not_found");
    }
    let harness_id = harness_of(agent_id);
    let agents_state = load_agents_state(profile)?;
    let options_map = load_agent_options(profile)?;
    let agent_providers = load_agent_providers(profile)?;
    let providers = load_providers(profile)?;

    let cfg = find_harness(harness_id)
        .filter(|s| s.supports_model_providers)
        .and_then(|_| agent_providers.get(agent_id));
    let official_disabled = cfg.is_some_and(|c| c.official_disabled);

    let table = build_agent_model_rows(
        agent_id,
        harness_id,
        agents_state.get(agent_id),
        options_map.get(agent_id),
        cfg,
        &providers,
    );

    let now = now_ms();
    let stored_mode = inventory
        .parsed
        .start_modes
        .get(agent_id)
        .map(String::as_str);
    let stored_mode_danger = stored_mode.is_some_and(|mode| {
        is_start_mode(agent_id, mode)
            && (is_full_access_mode(mode, agent_id) || is_unrestricted_sandbox_mode(mode))
    });

    // Offline service never spawns CLIs for live option discovery.
    let refresh: Option<&'static str> =
        if op == "refreshModels" && !official_disabled && !inventory.is_disabled(agent_id) {
            Some("later")
        } else {
            None
        };

    let mut quotas = Map::new();
    for active_id in inventory.active_ids_sorted() {
        let q = quota_choices(
            agents_state.get(&active_id),
            options_map.get(&active_id),
            now,
        );
        quotas.insert(active_id, q);
    }

    let mut out = table.into_json_map();
    out.insert(
        "verifyAccount".to_owned(),
        verification_notice(harness_id, agents_state.get(agent_id)).unwrap_or(Value::Null),
    );
    out.insert(
        "storedModeDanger".to_owned(),
        Value::Bool(stored_mode_danger),
    );
    out.insert(
        "refresh".to_owned(),
        refresh.map_or(Value::Null, |s| Value::String(s.to_owned())),
    );
    out.insert("quotas".to_owned(), Value::Object(quotas));

    Ok((Value::Object(out), None))
}

pub(super) fn handle_pin_mutation(
    profile: &Path,
    raw: &Value,
    agent_id: &str,
    op: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    check_allowed_fields(data, &["action", "agentId", "op", "ids"])?;
    let max_ids = if op == "unpin" { 1 } else { MAX_PINNED_MODELS };
    let ids = checked_unique_ids(data.get("ids"), max_ids)?;

    let inventory = AgentInventory::load(raw)?;
    let mut doc = match read_state_json(profile, OPTIONS_FILE)? {
        Some(v) => v,
        None => json!({ "version": 1, "agents": {} }),
    };

    let parsed_options = super::state::parse_agent_options_doc(&doc);
    let aliases = model_aliases(parsed_options.get(agent_id));
    let pins: Vec<String> = parsed_options
        .get(agent_id)
        .map(|o| o.pinned.clone())
        .unwrap_or_default();

    let mut saved: Vec<String> = Vec::new();
    for id in &ids {
        for pin in &pins {
            let shown = aliases.get(pin).map(String::as_str).unwrap_or(pin.as_str());
            if shown == id.as_str() {
                saved.push(pin.clone());
            }
        }
    }

    let next_pins = if op == "unpin" {
        let remove_set: HashSet<&str> = saved.iter().map(String::as_str).collect();
        pins.iter()
            .filter(|p| !remove_set.contains(p.as_str()))
            .cloned()
            .collect()
    } else if !saved.is_empty() {
        reorder_pinned_models(&pins, &saved)
    } else {
        pins.clone()
    };

    if next_pins != pins {
        let root = doc.as_object_mut().ok_or(REQUEST_FAILED)?;
        if root.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(REQUEST_FAILED);
        }
        let agents_map = root
            .entry("agents")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or(REQUEST_FAILED)?;
        let entry = agents_map
            .entry(agent_id.to_owned())
            .or_insert_with(|| json!({ "config": [], "remembered": {} }))
            .as_object_mut()
            .ok_or(REQUEST_FAILED)?;
        entry.insert(
            "pinned".to_owned(),
            Value::Array(next_pins.into_iter().map(Value::String).collect()),
        );

        let mut text = serde_json::to_string(&doc).map_err(|_| REQUEST_FAILED)?;
        text.push('\n');
        let target = profile.join("state").join(OPTIONS_FILE);
        write_file_atomic(&target, text.as_bytes())?;
    }

    let overview = agents::overview(profile, &inventory.raw_with_agents).ok_or(REQUEST_FAILED)?;
    Ok((overview, None))
}

pub(super) fn handle_verify_account(
    profile: &Path,
    raw: &Value,
    agent_id: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    handle_verify_account_with_opener(profile, raw, agent_id, data, open_system_browser)
}

pub(super) fn handle_verify_account_with_opener<F>(
    profile: &Path,
    raw: &Value,
    agent_id: &str,
    data: &Map<String, Value>,
    opener: F,
) -> Result<(Value, Option<(Value, Value)>), &'static str>
where
    F: FnOnce(&str) -> Result<(), &'static str>,
{
    check_allowed_fields(data, &["action", "agentId", "op", "link"])?;
    let link = data.get("link").and_then(Value::as_str);
    if link != Some("verify") && link != Some("help") {
        return Err("invalid_request");
    }

    let inventory = AgentInventory::load(raw)?;
    if !inventory.registered.contains_key(agent_id) || inventory.is_disabled(agent_id) {
        return Err("not_found");
    }

    let agents_state = load_agents_state(profile)?;
    let links = verification_links(harness_of(agent_id), agents_state.get(agent_id))
        .ok_or("operation_restricted")?;
    let target = match link {
        Some("verify") => links.verify,
        Some("help") => links.help,
        _ => None,
    }
    .ok_or("operation_restricted")?;

    opener(&target)?;
    Ok((json!({ "agentId": agent_id, "opened": true }), None))
}

// ---------------------------------------------------------------------------
// Agent model row projection and origin resolution
// ---------------------------------------------------------------------------

struct LightModelItem {
    id: String,
    name: String,
    group: Option<String>,
    provider: bool,
    upstream: Option<String>,
    aliases: Vec<String>,
}

struct ModelRow {
    id: String,
    name: String,
    no_levels: bool,
    model_id: String,
    source_id: String,
    compact_key: Option<String>,
    context: String,
    efforts: Vec<(String, String)>,
    named_source: String,
    source: String,
    upstream: String,
}

struct AgentModelTable {
    agent_id: String,
    rows: Vec<ModelRow>,
    aliases: HashMap<String, String>,
    implicit_models: Vec<String>,
    official_disabled: bool,
    cleared: Vec<(String, String)>,
    writes: bool,
    observed_at: Option<i64>,
    withheld: bool,
}

impl AgentModelTable {
    fn into_json_map(self) -> Map<String, Value> {
        let rows: Vec<Value> = self
            .rows
            .into_iter()
            .map(|r| {
                let efforts: Vec<Value> = r
                    .efforts
                    .into_iter()
                    .map(|(id, name)| json!({ "id": id, "name": name }))
                    .collect();
                json!({
                    "namedSource": r.named_source,
                    "id": r.id,
                    "name": r.name,
                    "noLevels": r.no_levels,
                    "modelId": r.model_id,
                    "sourceId": r.source_id,
                    "compactKey": r.compact_key,
                    "context": r.context,
                    "efforts": efforts,
                    "source": r.source,
                    "upstream": r.upstream,
                })
            })
            .collect();
        let aliases: Map<String, Value> = self
            .aliases
            .into_iter()
            .map(|(k, v)| (k, Value::String(v)))
            .collect();
        let cleared: Vec<Value> = self
            .cleared
            .into_iter()
            .map(|(id, name)| json!({ "id": id, "name": name }))
            .collect();
        let implicit_models: Vec<Value> = self
            .implicit_models
            .into_iter()
            .map(Value::String)
            .collect();

        let mut map = Map::new();
        map.insert("agentId".to_owned(), Value::String(self.agent_id));
        map.insert("rows".to_owned(), Value::Array(rows));
        map.insert("aliases".to_owned(), Value::Object(aliases));
        map.insert("implicitModels".to_owned(), Value::Array(implicit_models));
        map.insert(
            "officialDisabled".to_owned(),
            Value::Bool(self.official_disabled),
        );
        map.insert("cleared".to_owned(), Value::Array(cleared));
        map.insert("writes".to_owned(), Value::Bool(self.writes));
        map.insert(
            "observedAt".to_owned(),
            self.observed_at.map_or(Value::Null, Value::from),
        );
        map.insert("withheld".to_owned(), Value::Bool(self.withheld));
        map
    }
}

struct OriginInput {
    key: String,
    display_name: String,
    model_id: String,
    source_id: String,
    source_name: String,
    source_hint: Option<String>,
}

fn build_agent_model_rows(
    agent_id: &str,
    harness_id: &str,
    cached_agent: Option<&CachedAgentRecord>,
    entry: Option<&CachedAgentOptions>,
    config: Option<&AgentProviderConfig>,
    providers: &[ProviderRecord],
) -> AgentModelTable {
    let own = official_choices(entry);
    let supports_providers =
        find_harness(harness_id).is_some_and(|spec| spec.supports_model_providers);
    let bound = supports_providers.then_some(config).flatten();
    let official_disabled = bound.is_some_and(|c| c.official_disabled);

    let mut rows: Vec<ModelRow> = Vec::new();
    let mut origin_items: Vec<OriginInput> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let visible: Vec<&RichOptionChoice> = own
        .iter()
        .copied()
        .filter(|c| c.shown_as.is_none())
        .collect();
    let groups: HashSet<&str> = visible
        .iter()
        .filter_map(|c| c.group.as_deref().filter(|g| !g.is_empty()))
        .collect();
    let via_set: HashSet<String> = visible
        .iter()
        .filter_map(|c| extract_via_gateway(c.description.as_deref()?))
        .collect();
    let gateway: Option<String> = if via_set.len() == 1 {
        via_set.iter().next().and_then(|v| safe_text(v, 128))
    } else {
        None
    };

    let account = cached_agent.and_then(|a| a.account.as_ref());
    let own_source = gateway
        .clone()
        .or_else(|| {
            account
                .filter(|a| a.kind != "none")
                .and_then(|a| safe_text(&a.label, 128))
        })
        .unwrap_or_default();

    let fallback_effort =
        entry.and_then(|e| e.config.iter().find(|o| o.category == "thought_level"));

    if !official_disabled
        && let Some(model_opt) = own_model_option(entry)
        && let Some(listed_vec) = select_model_choices(agent_id, model_opt, &own)
    {
        let listed: HashMap<&str, &str> = listed_vec
            .iter()
            .map(|(id, name)| (id.as_str(), name.as_str()))
            .collect();
        for choice in &visible {
            let value = choice.value.as_str();
            let Some(name) = listed.get(value).copied().and_then(|n| safe_text(n, 256)) else {
                continue;
            };
            if safe_text(value, 1024).as_deref() != Some(value) || !seen.insert(value.to_owned()) {
                continue;
            }
            let raw_mid = choice
                .model_id
                .as_deref()
                .filter(|mid| !value.ends_with(&format!("/{mid}")))
                .unwrap_or(value);
            let model_id = safe_text(raw_mid, 512).unwrap_or_else(|| value.to_owned());
            let group = if groups.len() > 1 && account.map(|a| a.kind.as_str()) != Some("gateway") {
                choice.group.as_deref().and_then(|g| safe_text(g, 128))
            } else {
                None
            };
            let compact_key = if harness_id == "claude-code" {
                let canonical = canonical_claude_model(value);
                if is_synthetic_claude_gateway_alias(&canonical) {
                    None
                } else {
                    Some(canonical)
                }
            } else {
                Some(value.to_owned())
            };
            let context = if account.map(|a| a.kind.as_str()) == Some("gateway")
                && let Some(suffix) = extract_bracket_context(&model_id)
            {
                suffix
            } else {
                format_context_tokens(choice.context_window.unwrap_or(0))
            };
            let no_levels = entry.is_some_and(|e| e.no_levels.iter().any(|m| m.as_str() == value));
            let effort_opt = entry.and_then(|e| e.levels.get(value)).or(fallback_effort);
            let efforts = if no_levels {
                Vec::new()
            } else {
                model_efforts(effort_opt)
            };
            let source_id = group
                .as_ref()
                .map(|g| format!("native:{g}"))
                .unwrap_or_default();
            let source_name = group.unwrap_or_else(|| own_source.clone());

            origin_items.push(OriginInput {
                key: value.to_owned(),
                display_name: name.clone(),
                model_id: model_id.clone(),
                source_id: source_id.clone(),
                source_name,
                source_hint: None,
            });
            rows.push(ModelRow {
                id: value.to_owned(),
                name,
                no_levels,
                model_id,
                source_id,
                compact_key,
                context,
                efforts,
                named_source: String::new(),
                source: String::new(),
                upstream: String::new(),
            });
        }
    }

    let mut cleared: Vec<(String, String)> = Vec::new();
    let by_id: HashMap<&str, &ProviderRecord> =
        providers.iter().map(|p| (p.id.as_str(), p)).collect();

    if let Some(bound_cfg) = bound {
        for binding in &bound_cfg.bindings {
            let Some(provider) = by_id.get(binding.provider_id.as_str()).copied() else {
                continue;
            };
            if provider.disabled
                || !provider_route_available(harness_id, provider, binding.convert, None, &[])
            {
                continue;
            }
            let source = safe_text(&provider.name, 128).unwrap_or_else(|| provider.id.clone());
            let offered = offered_provider_models(provider);
            if provider_models_cleared(provider, &offered) {
                cleared.push((provider.id.clone(), source));
                continue;
            }
            let ids: Vec<&str> = if !offered.is_empty() {
                offered.iter().map(|m| m.id.as_str()).collect()
            } else if let Some(main) = binding.main_model.as_deref() {
                vec![main]
            } else {
                Vec::new()
            };
            let model_map: HashMap<&str, &ProviderModelRecord> =
                offered.iter().map(|m| (m.id.as_str(), *m)).collect();
            let host = first_endpoint_host(&provider.endpoints);

            for mid in ids {
                let mrec = model_map.get(mid).copied();
                let protos = mrec.map(|m| m.protocols.as_slice()).unwrap_or(&[]);
                if !provider_route_available(
                    harness_id,
                    provider,
                    binding.convert,
                    Some(mid),
                    protos,
                ) {
                    continue;
                }
                let encoded = encode_provider_model_choice(&provider.id, mid);
                if safe_text(&encoded, 1024).as_deref() != Some(encoded.as_str())
                    || !seen.insert(encoded.clone())
                {
                    continue;
                }
                let name = mrec
                    .and_then(|m| m.name.as_deref())
                    .and_then(|s| safe_text(s, 256))
                    .unwrap_or_else(|| mid.to_owned());
                let efforts =
                    resolve_provider_efforts(harness_id, mid, mrec, entry.map(|e| &e.levels));
                let no_levels = efforts.is_empty();
                let context = if mrec.is_some_and(|m| m.codex_keeps_window) && harness_id == "codex"
                {
                    String::new()
                } else {
                    format_context_tokens(mrec.and_then(|m| m.context_window).unwrap_or(0))
                };

                origin_items.push(OriginInput {
                    key: encoded.clone(),
                    display_name: name.clone(),
                    model_id: mid.to_owned(),
                    source_id: provider.id.clone(),
                    source_name: source.clone(),
                    source_hint: host.clone(),
                });
                rows.push(ModelRow {
                    id: encoded,
                    name,
                    no_levels,
                    model_id: mid.to_owned(),
                    source_id: provider.id.clone(),
                    compact_key: None,
                    context,
                    efforts,
                    named_source: String::new(),
                    source: String::new(),
                    upstream: String::new(),
                });
            }
        }
    }

    let origins = resolve_model_origins(&origin_items);
    for row in &mut rows {
        let (src, up) = origins
            .get(&row.id)
            .cloned()
            .unwrap_or_else(|| (String::new(), String::new()));
        row.named_source = if !row.source_id.is_empty() {
            src.clone()
        } else {
            gateway.clone().unwrap_or_default()
        };
        row.source = src;
        row.upstream = up;
    }

    let implicit_models = providers
        .iter()
        .filter(|p| !p.disabled && !p.models_picked)
        .map(|p| p.id.clone())
        .collect();
    let writes = bound.is_some_and(|c| c.bindings.iter().any(|b| b.terminal_enabled));
    let withheld = harness_id == "cursor"
        && entry.is_none_or(|e| e.new_models.is_empty())
        && own.len() > 1
        && !own.iter().any(|c| {
            let text = format!("{} {}", c.value, c.name).to_ascii_lowercase();
            text.contains("claude") || text.contains("gpt") || text.contains("gemini")
        });

    AgentModelTable {
        agent_id: agent_id.to_owned(),
        rows,
        aliases: model_aliases(entry),
        implicit_models,
        official_disabled,
        cleared,
        writes,
        observed_at: entry.and_then(|e| e.observed_at),
        withheld,
    }
}

fn own_model_option(entry: Option<&CachedAgentOptions>) -> Option<&RichConfigOption> {
    entry?.config.iter().find(|item| item.category == "model")
}

fn official_choices(entry: Option<&CachedAgentOptions>) -> Vec<&RichOptionChoice> {
    own_model_option(entry)
        .map(|opt| {
            opt.choices
                .iter()
                .filter(|c| !is_kettu_managed_choice(&c.value))
                .collect()
        })
        .unwrap_or_default()
}

fn model_aliases(entry: Option<&CachedAgentOptions>) -> HashMap<String, String> {
    let mut aliases = HashMap::new();
    for choice in official_choices(entry) {
        if let Some(shown) = choice.shown_as.as_deref()
            && safe_text(shown, 256).as_deref() == Some(shown)
            && safe_text(&choice.value, 256).as_deref() == Some(choice.value.as_str())
        {
            aliases.insert(choice.value.clone(), shown.to_owned());
        }
    }
    aliases
}

fn select_model_choices(
    agent_id: &str,
    option: &RichConfigOption,
    choices: &[&RichOptionChoice],
) -> Option<Vec<(String, String)>> {
    if !valid_wire_id(&option.id, 256) || option.id == "mode" || option.id == "__mode" {
        return None;
    }
    let is_agy = harness_of(agent_id) == "antigravity";
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(choices.len());
    for choice in choices {
        if is_kettu_managed_choice(&choice.value) {
            continue;
        }
        if !valid_wire_id(&choice.value, 256) || (is_agy && !is_valid_agy_model_id(&choice.value)) {
            continue;
        }
        if !seen.insert(choice.value.as_str()) {
            return None;
        }
        let trimmed = choice.name.trim();
        let name = if valid_wire_id(trimmed, 256) {
            trimmed.to_owned()
        } else {
            choice.value.clone()
        };
        out.push((choice.value.clone(), name));
    }
    Some(out)
}

fn model_efforts(option: Option<&RichConfigOption>) -> Vec<(String, String)> {
    let Some(opt) = option else {
        return Vec::new();
    };
    opt.choices
        .iter()
        .filter_map(|c| {
            if c.value.is_empty() || safe_text(&c.value, 64).as_deref() != Some(c.value.as_str()) {
                return None;
            }
            let name = safe_text(&c.name, 128).unwrap_or_else(|| c.value.clone());
            Some((c.value.clone(), name))
        })
        .collect()
}

fn resolve_provider_efforts(
    harness_id: &str,
    model_id: &str,
    model: Option<&ProviderModelRecord>,
    known_levels: Option<&HashMap<String, RichConfigOption>>,
) -> Vec<(String, String)> {
    if model.and_then(|m| m.reasoning) == Some(false) {
        return Vec::new();
    }
    let has_own = model.is_some_and(|m| !m.reasoning_levels.is_empty());
    if !matches!(
        harness_id,
        "claude-code" | "deepseek" | "antigravity" | "pi"
    ) && !has_own
        && let Some(known) = known_levels.and_then(|map| map.get(model_id))
    {
        let usable = known.choices.iter().any(|c| {
            !matches!(
                c.value.trim().to_ascii_lowercase().as_str(),
                "" | "none" | "off" | "default"
            )
        });
        if usable {
            return model_efforts(Some(known));
        }
    }

    let levels = provider_model_effort_levels(harness_id, model);
    if levels.is_empty() {
        return Vec::new();
    }
    levels
        .into_iter()
        .map(|lvl| (lvl.clone(), capitalize_effort(&lvl)))
        .collect()
}

fn provider_model_effort_levels(
    harness_id: &str,
    model: Option<&ProviderModelRecord>,
) -> Vec<String> {
    let explicit: Vec<String> = model
        .map(|m| {
            m.reasoning_levels
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let reasoning_on = model.and_then(|m| m.reasoning) == Some(true);

    let allowed: &[&str] = match harness_id {
        "claude-code" => &["low", "medium", "high", "xhigh", "max"],
        "codex" | "pi" | "opencode" | "kilo" | "omp" => {
            &["none", "minimal", "low", "medium", "high", "xhigh"]
        }
        "deepseek" | "kimi" | "mistral-vibe" | "goose" => &["off", "low", "medium", "high"],
        "grok" | "minimax" | "droid" | "hermes" | "dimcode" | "kimchi" => {
            &["low", "medium", "high"]
        }
        _ => return Vec::new(),
    };

    if !explicit.is_empty() {
        let mut out: Vec<String> = Vec::new();
        for level in explicit {
            let mapped = if matches!(harness_id, "deepseek" | "kimi" | "mistral-vibe" | "goose")
                && level == "none"
            {
                "off"
            } else {
                level.as_str()
            };
            if allowed.contains(&mapped) && !out.iter().any(|x| x.as_str() == mapped) {
                out.push(mapped.to_owned());
            }
        }
        return out;
    }

    if reasoning_on {
        return ["low", "medium", "high"]
            .into_iter()
            .map(str::to_owned)
            .collect();
    }
    Vec::new()
}

fn capitalize_effort(level: &str) -> String {
    match level {
        "xhigh" => "Extra high".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        }
    }
}

fn harness_supported_protocols(harness_id: &str) -> &'static [&'static str] {
    match harness_id {
        "claude-code" => &["anthropic"],
        "codex" | "muse" => &["responses"],
        "opencode" | "pi" | "kilo" => &["anthropic", "chat", "responses"],
        "deepseek" | "fast-agent" | "codewhale" | "mistral-vibe" | "zcode" | "copilot" | "grok" => {
            &["chat", "responses", "anthropic"]
        }
        "gemini" => &["gemini"],
        "goose" | "junie" | "vtcode" | "qoder" | "qoder-cn" | "dimcode" | "kimchi" | "trae"
        | "cline" | "qwen" => &["chat", "responses", "anthropic", "gemini"],
        "deepagents" => &["anthropic", "responses"],
        "poolside" | "dirac" | "sigit" | "glm" | "minion" | "crow-cli" => &["chat"],
        "codebuddy" | "hermes" => &["chat", "responses"],
        "omp" | "minimax" | "kimi" => &["anthropic", "chat", "responses", "gemini"],
        "antigravity" => &["gemini", "chat"],
        "stakpak" => &["anthropic", "chat"],
        "droid" => &["anthropic", "responses", "chat"],
        _ => &[],
    }
}

fn provider_route_available(
    harness_id: &str,
    provider: &ProviderRecord,
    convert: bool,
    model_id: Option<&str>,
    model_protocols: &[String],
) -> bool {
    let mut supported = harness_supported_protocols(harness_id);
    if harness_id == "stakpak"
        && let Some(id) = model_id
    {
        supported = if id.starts_with("anthropic/") || id.contains("claude") {
            &["anthropic"]
        } else if id.starts_with("openai/") || id.contains("gpt") {
            &["chat"]
        } else {
            &[]
        };
    }
    if supported.is_empty() {
        return false;
    }
    let available = |proto: &str| {
        provider.endpoints.contains_key(proto)
            && (model_protocols.is_empty() || model_protocols.iter().any(|p| p == proto))
    };
    if supported.iter().any(|&proto| available(proto)) {
        return true;
    }
    if !PROVIDER_PROTOCOLS.iter().any(|&proto| available(proto)) {
        return false;
    }
    if matches!(harness_id, "opencode" | "pi" | "deepseek") {
        return false;
    }
    convert
}

fn offered_provider_models(provider: &ProviderRecord) -> Vec<&ProviderModelRecord> {
    if provider.disabled {
        return Vec::new();
    }
    let available: Vec<&ProviderModelRecord> = provider
        .models
        .iter()
        .filter(|m| !m.missing_upstream)
        .collect();
    let enabled: Vec<&ProviderModelRecord> =
        available.iter().copied().filter(|m| m.enabled).collect();
    if !enabled.is_empty() || provider.models_picked {
        enabled
    } else {
        available
    }
}

fn provider_models_cleared(provider: &ProviderRecord, offered: &[&ProviderModelRecord]) -> bool {
    provider.models_picked && !provider.models.is_empty() && offered.is_empty()
}

fn first_endpoint_host(endpoints: &HashMap<String, String>) -> Option<String> {
    let mut keys: Vec<&String> = endpoints.keys().collect();
    keys.sort();
    for k in keys {
        let Ok(parsed) = Url::parse(&endpoints[k]) else {
            continue;
        };
        if let Some(host) = parsed.host_str() {
            return Some(match parsed.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            });
        }
    }
    None
}

fn model_id_namespace(model_id: &str) -> Option<String> {
    let trimmed = model_id.trim();
    let slash = trimmed.rfind('/')?;
    if slash == 0 || slash + 1 >= trimmed.len() {
        return None;
    }
    let prefix = trimmed[..slash].trim();
    (!prefix.is_empty()).then(|| prefix.to_owned())
}

fn upstream_of(item: &OriginInput) -> String {
    let own = format!("{}/", item.source_name.trim()).to_ascii_lowercase();
    let bare = item.model_id.trim();
    let rest = if own != "/" && bare.to_ascii_lowercase().starts_with(&own) {
        &bare[own.len()..]
    } else {
        bare
    };
    model_id_namespace(rest).unwrap_or_default()
}

fn resolve_model_origins(items: &[OriginInput]) -> HashMap<String, (String, String)> {
    let mut sources: HashMap<&str, &OriginInput> = HashMap::new();
    for item in items {
        sources.insert(item.source_id.as_str(), item);
    }

    let names: Vec<String> = sources
        .values()
        .map(|one| one.source_name.trim().to_ascii_lowercase())
        .collect();
    let mut labels: HashMap<&str, String> = HashMap::new();
    for (&sid, one) in &sources {
        let name = one.source_name.trim();
        let name_lower = name.to_ascii_lowercase();
        let hint = one.source_hint.as_deref().unwrap_or("").trim();
        let count = names
            .iter()
            .filter(|n| n.as_str() == name_lower.as_str())
            .count();
        if name.is_empty() || count < 2 {
            labels.insert(
                sid,
                if !name.is_empty() {
                    name.to_owned()
                } else {
                    hint.to_owned()
                },
            );
            continue;
        }
        let hint_lower = hint.to_ascii_lowercase();
        let hint_count = sources
            .values()
            .filter(|other| other.source_name.trim().eq_ignore_ascii_case(name))
            .filter(|other| {
                other
                    .source_hint
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case(&hint_lower)
            })
            .count();
        let apart = if hint_count < 2 { hint } else { sid };
        let label = if !apart.is_empty() {
            format!("{name} \u{00b7} {apart}")
        } else {
            name.to_owned()
        };
        labels.insert(sid, label);
    }

    let mut upstreams: HashMap<&str, HashSet<String>> = HashMap::new();
    for item in items {
        upstreams
            .entry(item.source_id.as_str())
            .or_default()
            .insert(upstream_of(item).to_ascii_lowercase());
    }

    let mut read_rows: Vec<(&OriginInput, String, String)> = Vec::with_capacity(items.len());
    let mut reading_ids: HashMap<String, HashSet<String>> = HashMap::new();
    for item in items {
        let upstream = if upstreams
            .get(item.source_id.as_str())
            .is_some_and(|set| set.len() > 1)
        {
            upstream_of(item)
        } else {
            String::new()
        };
        let reading = format!(
            "{}\0{}\0{}",
            item.source_id,
            upstream,
            item.display_name.trim()
        )
        .to_ascii_lowercase();
        reading_ids
            .entry(reading.clone())
            .or_default()
            .insert(item.model_id.trim().to_owned());
        read_rows.push((item, upstream, reading));
    }

    let mut out = HashMap::with_capacity(items.len());
    for (item, upstream, reading) in read_rows {
        let source = labels
            .get(item.source_id.as_str())
            .cloned()
            .unwrap_or_default();
        let final_upstream = if reading_ids.get(&reading).is_some_and(|set| set.len() > 1) {
            item.model_id.trim().to_owned()
        } else {
            upstream
        };
        out.insert(item.key.clone(), (source, final_upstream));
    }
    out
}

fn canonical_claude_model(id: &str) -> String {
    let stripped = match id.rfind('[') {
        Some(idx) if id.ends_with(']') => &id[..idx],
        _ => id,
    };
    let no_date = if stripped.len() >= 9
        && stripped.as_bytes()[stripped.len() - 9] == b'-'
        && stripped.as_bytes()[stripped.len() - 8..]
            .iter()
            .all(u8::is_ascii_digit)
    {
        &stripped[..stripped.len() - 9]
    } else {
        stripped
    };
    no_date.to_ascii_lowercase()
}

fn is_synthetic_claude_gateway_alias(canonical: &str) -> bool {
    let s = canonical.trim();
    for prefix in ["anthropic/magpie-", "mythos-magpie-", "claude-magpie-"] {
        if let Some(rest) = s.strip_prefix(prefix)
            && rest.len() == 10
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    if let Some(rest) = s.strip_prefix("magpie-")
        && rest.len() > 21
        && rest.as_bytes()[..10].iter().all(u8::is_ascii_digit)
        && rest[10..].starts_with(".anthropic.")
        && !rest[21..].is_empty()
        && !rest[21..].chars().any(char::is_whitespace)
    {
        return true;
    }
    false
}

fn extract_via_gateway(description: &str) -> Option<String> {
    if let Some(idx) = description.find("via ") {
        let valid_prefix = idx == 0
            || description[..idx].ends_with(" \u{00b7} ")
            || description[..idx].ends_with("\t\u{00b7} ");
        if valid_prefix {
            let tail = description[idx + 4..].trim();
            if !tail.is_empty() {
                return Some(tail.to_owned());
            }
        }
    }
    None
}

fn extract_bracket_context(model_id: &str) -> Option<String> {
    let open = model_id.rfind('[')?;
    if !model_id.ends_with(']') {
        return None;
    }
    let inner = &model_id[open + 1..model_id.len() - 1];
    if inner.len() >= 2 {
        let last = inner.as_bytes()[inner.len() - 1].to_ascii_lowercase();
        let digits = &inner[..inner.len() - 1];
        if matches!(last, b'k' | b'm') && digits.bytes().all(|b| b.is_ascii_digit()) {
            return Some(inner.to_ascii_uppercase());
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Model line formatting (`roleModels`)
// ---------------------------------------------------------------------------

struct ModelLineCfg {
    order: Vec<&'static str>,
    hidden: Vec<&'static str>,
    source_full: bool,
}

fn read_model_line(value: Option<&Value>) -> ModelLineCfg {
    const ALL_PARTS: [&str; 3] = ["model", "effort", "source"];
    let obj = value.and_then(Value::as_object);
    let parse_parts = |key: &str| -> Vec<&'static str> {
        let mut out = Vec::new();
        if let Some(arr) = obj.and_then(|o| o.get(key)).and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(&part) = ALL_PARTS.iter().find(|&&p| p == s)
                    && !out.contains(&part)
                {
                    out.push(part);
                }
            }
        }
        out
    };
    let mut order = parse_parts("order");
    for part in ALL_PARTS {
        if !order.contains(&part) {
            order.push(part);
        }
    }
    let mut hidden = parse_parts("hidden");
    hidden.retain(|&p| p != "model");
    let source_full = obj.and_then(|o| o.get("source")).and_then(Value::as_str) == Some("full");
    ModelLineCfg {
        order,
        hidden,
        source_full,
    }
}

fn shown_model_parts(line: &ModelLineCfg) -> Vec<&'static str> {
    line.order
        .iter()
        .copied()
        .filter(|p| !line.hidden.contains(p))
        .collect()
}

// ---------------------------------------------------------------------------
// Light-agent eligibility & pin reordering
// ---------------------------------------------------------------------------

pub(super) fn answers_for_others(agent_id: &str, version: Option<&str>) -> bool {
    match harness_of(agent_id) {
        "claude-code" | "codex" | "opencode" | "pi" => true,
        "antigravity" => match version {
            None => true,
            Some(v) => compare_versions(v, AGY_CLEAN_MIN_VERSION).is_ge(),
        },
        "junie" => version.is_none(),
        _ => false,
    }
}

pub(super) fn reorder_pinned_models(pinned: &[String], order: &[String]) -> Vec<String> {
    let mut moved: Vec<&str> = Vec::new();
    for item in order {
        if pinned.iter().any(|p| p == item) && !moved.contains(&item.as_str()) {
            moved.push(item.as_str());
        }
    }
    let moving: HashSet<&str> = moved.iter().copied().collect();
    let mut next = 0usize;
    pinned
        .iter()
        .map(|model| {
            if moving.contains(model.as_str()) {
                let replacement = moved[next].to_owned();
                next += 1;
                replacement
            } else {
                model.clone()
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Quota readings per model (`agentPage` `models`)
// ---------------------------------------------------------------------------

fn quota_choices(
    cached_agent: Option<&CachedAgentRecord>,
    entry: Option<&CachedAgentOptions>,
    now: i64,
) -> Value {
    let option = own_model_option(entry);
    let models = official_choices(entry);
    let default_model = option
        .map(|o| o.value.as_str())
        .filter(|v| !v.is_empty() && models.iter().any(|m| m.value.as_str() == *v))
        .or_else(|| models.first().map(|m| m.value.as_str()));

    let mut readings = Map::new();
    if let Some(limits) = cached_agent
        .map(|a| a.limits.as_slice())
        .filter(|l| !l.is_empty())
    {
        let mut candidates: Vec<&str> = Vec::with_capacity(models.len() + 1);
        candidates.push("");
        for m in &models {
            if safe_text(&m.value, 256).as_deref() == Some(m.value.as_str()) {
                candidates.push(m.value.as_str());
            }
        }
        for value in candidates {
            let effective = if value.is_empty() {
                default_model
            } else {
                Some(value)
            };
            let relevant = limits_holding_model(limits, option, effective);
            let (exhausted, resets_at) = exhausted_reset_at(&relevant, now);
            let left = remaining_percent(&relevant, now);
            if exhausted || left.is_some() {
                readings.insert(
                    value.to_owned(),
                    json!({
                        "exhausted": exhausted,
                        "resetsAt": resets_at,
                        "left": left,
                    }),
                );
            }
        }
    }

    let signed_out = cached_agent
        .is_some_and(|a| a.sign_in.as_deref() == Some("required") || a.credential_expired);
    json!({
        "signedOut": signed_out,
        "defaultModel": default_model.and_then(|v| safe_text(v, 256)),
        "readings": Value::Object(readings),
    })
}

fn limits_holding_model<'a>(
    limits: &'a [CachedLimit],
    option: Option<&RichConfigOption>,
    chosen_model: Option<&str>,
) -> Vec<&'a CachedLimit> {
    let chosen = chosen_model.map(str::trim).filter(|s| !s.is_empty());
    if let Some(model_val) = chosen
        && is_model_outside_plan(option, model_val)
    {
        return limits
            .iter()
            .filter(|limit| {
                limit_matches_model(limit, option, Some(model_val)) && !limit.models.is_empty()
            })
            .collect();
    }
    limits
        .iter()
        .filter(|limit| limit_matches_model(limit, option, chosen))
        .collect()
}

fn is_model_outside_plan(option: Option<&RichConfigOption>, value: &str) -> bool {
    let Some(choice) = option.and_then(|o| o.choices.iter().find(|c| c.value == value)) else {
        return false;
    };
    choice
        .description
        .as_deref()
        .unwrap_or("")
        .split(['\n', '|', ',', ';', '(', ')', '\u{00b7}', '\u{2022}'])
        .any(|part| part.trim().eq_ignore_ascii_case("free"))
}

fn limit_matches_model(
    limit: &CachedLimit,
    option: Option<&RichConfigOption>,
    chosen: Option<&str>,
) -> bool {
    if limit.models.is_empty() {
        return true;
    }
    let Some(model_val) = chosen else {
        return false;
    };
    let lower = model_val.to_ascii_lowercase();
    let choice = option.and_then(|o| o.choices.iter().find(|c| c.value == model_val));
    let name_lower = choice.map(|c| c.name.to_ascii_lowercase());
    let mid_lower = choice
        .and_then(|c| c.model_id.as_deref())
        .map(str::to_ascii_lowercase);
    limit.models.iter().any(|listed| {
        let l = listed.to_ascii_lowercase();
        lower == l
            || lower.contains(&l)
            || l.contains(&lower)
            || name_lower.as_deref().is_some_and(|n| n.contains(&l))
            || mid_lower
                .as_deref()
                .is_some_and(|m| m == l || m.contains(&l))
    })
}

fn is_limit_exhausted(limit: &CachedLimit, now: i64) -> bool {
    if limit.extra_usage {
        return false;
    }
    if limit.resets_at.is_some_and(|ts| ts <= now) {
        return false;
    }
    limit.state == "reached" || limit.used_percent.is_some_and(|p| p >= 100.0)
}

fn exhausted_reset_at(limits: &[&CachedLimit], now: i64) -> (bool, Option<i64>) {
    let reached: Vec<&CachedLimit> = limits
        .iter()
        .copied()
        .filter(|l| is_limit_exhausted(l, now))
        .collect();
    if reached.is_empty() {
        return (false, None);
    }
    let mut latest: Option<i64> = None;
    for limit in reached {
        if let Some(ts) = limit.resets_at
            && ts > now
            && latest.is_none_or(|cur| ts > cur)
        {
            latest = Some(ts);
        }
    }
    (true, latest)
}

fn remaining_percent(limits: &[&CachedLimit], now: i64) -> Option<f64> {
    let mut max_used: Option<f64> = None;
    for limit in limits {
        if limit.extra_usage || limit.resets_at.is_some_and(|ts| ts <= now) {
            continue;
        }
        if let Some(used) = limit.used_percent
            && used.is_finite()
            && max_used.is_none_or(|cur| used > cur)
        {
            max_used = Some(used);
        }
    }
    max_used.map(|u| (100.0 - u).round().clamp(0.0, 100.0))
}

// ---------------------------------------------------------------------------
// Account verification links and safe HTTPS browser launcher
// ---------------------------------------------------------------------------

struct VerificationLinks {
    verify: Option<String>,
    help: Option<String>,
}

fn verification_links(
    harness_id: &str,
    cached_agent: Option<&CachedAgentRecord>,
) -> Option<VerificationLinks> {
    let record = cached_agent?;
    let err = record.limits_error.as_deref()?;
    if err.is_empty() {
        return None;
    }
    let action = record.limits_error_action.as_ref();
    let lower = err.to_ascii_lowercase();
    let mentions_verify =
        err.contains("VALIDATION_REQUIRED") || lower.contains("verify your account");
    if action.is_none() && !mentions_verify {
        return None;
    }
    let antigravity = harness_id == "antigravity";
    let verify = action
        .and_then(|a| a.url.as_deref())
        .and_then(validate_https_browser_url)
        .or_else(|| antigravity.then(|| GOOGLE_SECURITY_URL.to_owned()));
    let help = action
        .and_then(|a| a.learn_more_url.as_deref())
        .and_then(validate_https_browser_url)
        .or_else(|| (antigravity && action.is_none()).then(|| GOOGLE_ALERTS_URL.to_owned()));
    Some(VerificationLinks { verify, help })
}

fn verification_notice(
    harness_id: &str,
    cached_agent: Option<&CachedAgentRecord>,
) -> Option<Value> {
    let links = verification_links(harness_id, cached_agent)?;
    Some(json!({
        "verify": links.verify.is_some(),
        "help": links.help.is_some(),
        "fallback": links.verify.as_deref() == Some(GOOGLE_SECURITY_URL),
    }))
}

pub(super) fn validate_https_browser_url(target: &str) -> Option<String> {
    if target.is_empty() || target.len() > MAX_BROWSER_URL_CHARS {
        return None;
    }
    if target.chars().any(|c| {
        let code = c as u32;
        code <= 0x20 || code == 0x7f || (0x80..=0x9f).contains(&code) || is_bidi_char(c)
    }) {
        return None;
    }
    let after_scheme = target.strip_prefix("https://")?;
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return None;
    }
    let parsed = Url::parse(target).ok()?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if parsed.port() == Some(0) {
        return None;
    }
    let host = parsed.host_str()?;
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    if normalized == "localhost" || normalized == "127.0.0.1" || normalized == "[::1]" {
        return Some(parsed.to_string());
    }
    if let Ok(ip) = normalized.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return None;
        }
        return Some(parsed.to_string());
    }
    if !normalized.contains('.') {
        return None;
    }
    if PRIVATE_HOST_SUFFIXES
        .iter()
        .any(|suf| normalized.as_str() == *suf || normalized.ends_with(&format!(".{suf}")))
    {
        return None;
    }
    Some(parsed.to_string())
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (o[0] == 100 && (o[1] & 0xc0) == 64)
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
        || o[0] >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let seg = ip.segments();
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (seg[0] & 0xfe00) == 0xfc00
        || (seg[0] & 0xffc0) == 0xfe80
        || (seg[0] == 0x2001 && seg[1] == 0x0db8))
}

fn open_system_browser(url: &str) -> Result<(), &'static str> {
    let checked = validate_https_browser_url(url).ok_or("operation_restricted")?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use std::path::PathBuf;
        let system = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|p| {
                p.is_absolute()
                    && p.ends_with("Windows")
                    && p.components().count() == 3
                    && matches!(
                        p.components().next(),
                        Some(std::path::Component::Prefix(prefix))
                            if matches!(prefix.kind(), std::path::Prefix::Disk(_))
                    )
            })
            .ok_or(REQUEST_FAILED)?;
        let status = Command::new(system.join("System32").join("rundll32.exe"))
            .args(["url.dll,FileProtocolHandler", &checked])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .map_err(|_| REQUEST_FAILED)?;
        status.success().then_some(()).ok_or(REQUEST_FAILED)
    }
    #[cfg(target_os = "macos")]
    {
        let status = Command::new("/usr/bin/open")
            .arg(&checked)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| REQUEST_FAILED)?;
        status.success().then_some(()).ok_or(REQUEST_FAILED)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let opener = ["/usr/bin/xdg-open", "/bin/xdg-open"]
            .into_iter()
            .find(|p| Path::new(p).is_file())
            .ok_or(REQUEST_FAILED)?;
        let status = Command::new(opener)
            .arg(&checked)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|_| REQUEST_FAILED)?;
        status.success().then_some(()).ok_or(REQUEST_FAILED)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = checked;
        Err("operation_restricted")
    }
}
