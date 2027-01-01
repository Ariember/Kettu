//! Profile-owned model provider library. Network workers never write to the profile.
mod bindings;
mod bridge;
mod discovery;
mod launch;
mod network;
mod records;
mod store;

#[cfg(test)]
mod tests;

use super::{agents, jobs::storage};
pub(crate) use launch::{Choices, ProcessConfig, default_launch, encode};
pub use launch::{Launch, resolve_launch};
pub use network::{Completed, Task};
use records::{addresses, endpoint, hosts, key_held, local, models, project};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use storage::now_ms;
use store::Library;

type ResultOf<T> = Result<T, &'static str>;
const INVALID: &str = "invalid_request";
const FAILED: &str = "request_failed";
const RESTRICTED: &str = "operation_restricted";
const MISSING: &str = "not_found";
const CONFLICT: &str = "conflict";
const PROTOCOLS: [&str; 4] = ["anthropic", "chat", "responses", "gemini"];
const MAX_MODELS: usize = 500;

fn fields(data: &Value, allowed: &str) -> ResultOf<()> {
    if data
        .as_object()
        .ok_or(INVALID)?
        .keys()
        .any(|k| !allowed.split_ascii_whitespace().any(|x| x == k))
    {
        return Err("unexpected_field");
    }
    Ok(())
}

fn validate(data: &Value) -> ResultOf<&str> {
    let action = data["action"].as_str().ok_or(INVALID)?;
    let allowed = match action {
        "list" | "refresh" if data["catalog"] == true => "action catalog",
        "list" | "refresh" => "action",
        "getProvider" => "action providerId",
        "discover" | "discoverAgent" => "action agentId",
        "refreshBalance" | "probeProvider" | "syncModels" | "removeProvider" | "clearKey" => {
            "action providerId confirmed"
        }
        "refreshBalances" => "action providerIds confirmed",
        "confirmKey" => "action providerId expectedHosts confirmed",
        "bind" | "setConvert" => "action agentId providerId convert confirmed",
        "unbind" => "action agentId providerId confirmed",
        "setOfficialDisabled" => "action agentId disabled confirmed",
        "setDefault" => "action agentId target confirmed",
        "updateBinding" => {
            "action agentId providerId mainModel fastModel subagentModel contextWindow convert terminalEnabled confirmed"
        }
        "importDiscovered" | "importAgentDiscovered" => "action opaqueId name bindAgent confirmed",
        "applyModelSync" => "action providerId syncToken addIds removeIds confirmed",
        "createProvider" => {
            "action presetId routeId catalogSequence name endpoints authKind models apiKey confirmed"
        }
        "updateProvider" => {
            "action providerId name disabled turnedOn followPresetUpdates newModels routeId catalogSequence endpoints authKind endpointKeyPolicy clearAddressBoundConfig apiKey confirmed"
        }
        "setKey" => "action providerId apiKey confirmed",
        "toggleModel" => "action providerId modelId enabled confirmed",
        "batchSetModels" => "action providerId modelIds enabled replaceWithId confirmed",
        "upsertModel" => "action providerId model confirmed",
        "removeModel" => "action providerId modelId confirmed",
        _ => return Err("unsupported_op"),
    };
    fields(data, allowed)?;
    if (data.get("confirmed").is_some()
        || matches!(
            action,
            "confirmKey" | "removeProvider" | "importDiscovered" | "importAgentDiscovered"
        ))
        && data["confirmed"] != true
    {
        return Err(INVALID);
    }
    if allowed.split_ascii_whitespace().any(|k| k == "providerId") {
        provider_id(&data["providerId"])?;
    }
    for k in [
        "disabled",
        "turnedOn",
        "followPresetUpdates",
        "convert",
        "terminalEnabled",
        "clearAddressBoundConfig",
        "bindAgent",
    ] {
        if data.get(k).is_some_and(|v| !v.is_boolean()) {
            return Err(INVALID);
        }
    }
    Ok(action)
}

fn text(v: &Value, limit: usize) -> ResultOf<&str> {
    v.as_str()
        .map(str::trim)
        .filter(|s| {
            !s.is_empty() && s.encode_utf16().count() <= limit && !s.chars().any(char::is_control)
        })
        .ok_or(INVALID)
}

fn provider_id(v: &Value) -> ResultOf<&str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 64
                && s.as_bytes()[0].is_ascii_alphanumeric()
                && s.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-')
                })
        })
        .ok_or(INVALID)
}

fn model_id(v: &Value) -> ResultOf<&str> {
    let id = label(v, 256)?;
    if id.chars().any(char::is_whitespace) || id.starts_with("kettu-provider:") {
        return Err(INVALID);
    }
    Ok(id)
}

fn label(v: &Value, limit: usize) -> ResultOf<&str> {
    let value = text(v, limit)?;
    if value.contains("://") || agents::contains_secret_pattern(value) {
        return Err(INVALID);
    }
    Ok(value)
}

fn model_ids(values: &Value) -> ResultOf<HashSet<&str>> {
    let values = values
        .as_array()
        .filter(|v| v.len() <= MAX_MODELS)
        .ok_or(INVALID)?;
    let out = values
        .iter()
        .map(model_id)
        .collect::<ResultOf<HashSet<_>>>()?;
    if out.len() != values.len() {
        return Err(INVALID);
    }
    Ok(out)
}

fn token(prefix: &str) -> ResultOf<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| FAILED)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let id = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{prefix}_{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    ))
}

struct Agents {
    ordered: Vec<String>,
    entries: HashMap<String, agents::RegisteredAgent>,
}

impl Agents {
    fn load(raw: &Value) -> ResultOf<Self> {
        let parsed = agents::parse_settings(raw).map_err(|_| FAILED)?;
        let mut entries = agents::registered_agents(&parsed);
        entries.retain(|id, a| {
            !parsed.disabled_agents.contains(id) && !bindings::protocols(a.harness_id).is_empty()
        });
        let mut ordered = entries.keys().cloned().collect();
        agents::catalog::sort_agent_ids(&mut ordered, &parsed.agent_order);
        Ok(Self { ordered, entries })
    }
    fn get(&self, id: &str) -> ResultOf<&agents::RegisteredAgent> {
        self.entries.get(id).ok_or("agent_unavailable")
    }
}

#[derive(Default)]
pub struct State {
    revision: u64,
    catalog_sequence: Option<u64>,
    discovery: Option<Vec<discovery::Candidate>>,
    preview: Option<network::Preview>,
    pending_hosts: HashMap<String, Value>,
}

impl State {
    pub fn service(&mut self, profile: &Path, raw: &Value, data: &Value) -> ResultOf<Value> {
        let action = validate(data)?;
        let agents = Agents::load(raw)?;
        let mut lib = Library::load(profile)?;
        let mut catalog = None;
        let mut discovery_error = None;
        let pid = data["providerId"].as_str().unwrap_or_default();
        match action {
            "list" | "refresh" if data["catalog"] == true => {
                let manifest = records::catalog()?;
                self.catalog_sequence = manifest["sequence"].as_u64();
                catalog = Some(manifest);
                match discovery::scan(&agents, &lib, None) {
                    Ok(rows) => self.discovery = Some(rows),
                    Err(e) => {
                        self.discovery = None;
                        discovery_error = Some(e);
                    }
                }
            }
            "list" | "refresh" => {}
            "getProvider" => {
                lib.find(pid)?;
            }
            "discover" | "discoverAgent" => {
                let id = if action == "discoverAgent" || data.get("agentId").is_some() {
                    Some(text(&data["agentId"], 128)?)
                } else {
                    None
                };
                let mut rows = discovery::scan(&agents, &lib, id)?;
                if let Some(id) = id {
                    rows.extend(
                        self.discovery
                            .take()
                            .into_iter()
                            .flatten()
                            .filter(|c| c.agent_id != id),
                    );
                    rows.truncate(64);
                }
                self.discovery = Some(rows);
            }
            "importDiscovered" | "importAgentDiscovered" => {
                let opaque = text(&data["opaqueId"], 48)?;
                let candidate = self
                    .discovery
                    .as_ref()
                    .and_then(|rows| rows.iter().find(|c| c.opaque == opaque))
                    .ok_or(MISSING)?;
                discovery::import(candidate, &agents, &mut lib, data)?;
                lib.save(profile)?;
                if let Some(rows) = &mut self.discovery {
                    rows.retain(|c| c.opaque != opaque);
                }
            }
            "bind"
            | "unbind"
            | "setOfficialDisabled"
            | "setDefault"
            | "setConvert"
            | "updateBinding" => {
                bindings::edit(&mut lib, &agents, data)?;
                lib.save(profile)?;
            }
            "applyModelSync" => {
                let preview = self.preview.as_ref().ok_or(CONFLICT)?;
                preview.apply(&mut lib, data)?;
                lib.save(profile)?;
                self.preview = None;
            }
            "probeProvider" | "syncModels" | "refreshBalance" | "refreshBalances" => {
                return Err("session_busy");
            }
            _ => {
                // The wire confirmation contains host names only. Also match the
                // private path that was pending when this snapshot was projected.
                if action == "confirmKey"
                    && self.pending_hosts.get(pid) != Some(&lib.find(pid)?["endpoints"])
                {
                    return Err(CONFLICT);
                }
                records::edit(&mut lib, data, self.catalog_sequence)?;
                lib.save(profile)?;
                if self.preview.as_ref().is_some_and(|p| p.pid == pid) {
                    self.preview = None;
                }
            }
        }
        let mut out = self.snapshot(&agents, &lib)?;
        if let Some(catalog) = catalog {
            out["catalog"] = catalog;
        }
        if let Some(reason) = discovery_error {
            out["discoveryError"] = json!(reason);
        }
        Ok(out)
    }

    fn snapshot(&mut self, agents: &Agents, lib: &Library) -> ResultOf<Value> {
        let providers = lib
            .providers()
            .iter()
            .map(|p| project(p, lib))
            .collect::<ResultOf<Vec<_>>>()?;
        self.pending_hosts = lib
            .providers()
            .iter()
            .zip(&providers)
            .filter_map(|(p, wire)| {
                if wire["keyUnconfirmed"] != true {
                    return None;
                }
                Some((p["id"].as_str()?.to_owned(), p["endpoints"].clone()))
            })
            .collect();
        let rows = agents
            .ordered
            .iter()
            .take(64)
            .map(|id| bindings::project_agent(id, &agents.entries[id], lib))
            .collect::<Vec<_>>();
        let discovered = self
            .discovery
            .iter()
            .flatten()
            .filter(|c| agents.entries.contains_key(&c.agent_id))
            .map(|c| &c.wire)
            .collect::<Vec<_>>();
        let preview = self
            .preview
            .as_ref()
            .filter(|p| p.current(lib))
            .map(|p| p.wire(lib, agents));
        self.revision = self.revision.checked_add(1).ok_or(FAILED)?;
        Ok(
            json!({"revision":self.revision,"providers":providers,"agents":rows,"discoveredChecked": self.discovery.is_some(),
            "discovered":discovered,"syncPreview":preview,"partialWrite":null}),
        )
    }
}
