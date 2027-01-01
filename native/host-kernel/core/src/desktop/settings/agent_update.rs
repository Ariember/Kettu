//! Native Rust handlers for agent update and install-offer settings actions:
//! `agentSkipUpdate`, `agentUnskipUpdate`, `harnessAutoUpdate`,
//! `agentInstallOffer`, `agentUpdatePlan`, and `agentCheckUpdates`.
//!
//! Runs strictly offline on the broker thread using persisted profile caches
//! (`settings.json`, `state/agent-updates.json`, `state/acp-registry.json`)
//! and local filesystem metadata. Never performs network requests, never
//! spawns child processes, and never executes installs or upgrades.

mod meta;
mod state;

#[cfg(test)]
mod tests;

use std::collections::HashSet;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents;
use crate::desktop::agents::catalog::{
    HarnessSpec, LaunchKind, find_harness, harness_of, is_agent_id, is_default_agent, is_harness_id,
};

use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use meta::{RegistryCache, ToolEnv, follows_registry, load_registry_cache, update_meta};
use state::{
    AdapterUpdate, HarnessUpdateSummary, UpdatesStore, fingerprint_of, is_valid_fingerprint,
    load_updates_store, now_ms, resolve_harness_update, save_updates_store,
};

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "agentSkipUpdate"
            | "agentUnskipUpdate"
            | "harnessAutoUpdate"
            | "agentInstallOffer"
            | "agentUpdatePlan"
            | "agentCheckUpdates"
    )
}

pub(super) fn service(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let env = ToolEnv::from_process();
    service_with_env(profile, raw, snapshot, data, &env)
}

fn service_with_env(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
    env: &ToolEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "agentCheckUpdates" => handle_agent_check_updates(profile, raw, snapshot, obj, env),
        "harnessAutoUpdate" => handle_harness_auto_update(profile, raw, snapshot, obj, env),
        "agentInstallOffer" => handle_agent_install_offer(profile, raw, snapshot, obj, env),
        "agentUpdatePlan" => handle_agent_update_plan(profile, raw, snapshot, obj, env),
        "agentSkipUpdate" => handle_agent_skip_update(profile, raw, snapshot, obj, env),
        "agentUnskipUpdate" => handle_agent_unskip_update(profile, raw, snapshot, obj, env),
        _ => Err("unsupported_op"),
    }
}

fn require_agent_id(data: &Map<String, Value>) -> Result<&str, &'static str> {
    let id = data
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !is_agent_id(id) || harness_of(id) == "fake-agent" {
        return Err("invalid_request");
    }
    Ok(id)
}

fn require_harness_id(data: &Map<String, Value>) -> Result<&str, &'static str> {
    let id = data
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !is_harness_id(id) || id == "fake-agent" {
        return Err("invalid_request");
    }
    Ok(id)
}

fn registered_settings(raw: &Value, snapshot: &Value) -> Value {
    let mut input = if raw.is_object() {
        raw.clone()
    } else {
        Value::Object(Map::new())
    };
    let mut entries = Map::new();
    if let Some(existing) = raw.get("agents").and_then(Value::as_object)
        && raw.get("agentOverrides").is_none()
        && raw.get("detected").is_none()
    {
        entries = existing.clone();
    } else {
        entries.insert("codex".into(), json!({ "enabled": true }));
        entries.insert("antigravity".into(), json!({ "enabled": true }));
        if let Some(ids) = raw.get("detected").and_then(Value::as_array) {
            for id in ids.iter().filter_map(Value::as_str) {
                entries.insert(id.to_owned(), json!({ "enabled": true }));
            }
        }
        if let Some(overrides) = raw.get("agentOverrides").and_then(Value::as_object) {
            for (id, entry) in overrides {
                if let Some(fields) = entry.as_object() {
                    let slot = entries
                        .entry(id.clone())
                        .or_insert_with(|| Value::Object(Map::new()));
                    if let Some(slot_obj) = slot.as_object_mut() {
                        for (k, v) in fields {
                            slot_obj.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
        if let Some(binaries) = raw.get("agentBinaries").and_then(Value::as_object) {
            for (id, path) in binaries {
                let slot = entries
                    .entry(id.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(slot_obj) = slot.as_object_mut() {
                    slot_obj.insert("binaryPath".into(), path.clone());
                }
            }
        }
    }
    if let Some(obj) = input.as_object_mut() {
        obj.insert("agents".into(), Value::Object(entries));
        if let Some(general) = snapshot.get("general") {
            obj.insert("general".into(), general.clone());
        }
    }
    input
}

fn check_agents_enabled(snapshot: &Value) -> bool {
    snapshot
        .pointer("/updates/checkAgents")
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

fn disabled_agent_set(raw: &Value) -> HashSet<String> {
    raw.get("disabledAgents")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn build_enriched_overview(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    store: &UpdatesStore,
    registry: &RegistryCache,
    env: &ToolEnv,
) -> Result<Value, &'static str> {
    let reg = registered_settings(raw, snapshot);
    let mut overview = agents::overview(profile, &reg).ok_or("agent_unavailable")?;
    enrich_overview(&mut overview, raw, snapshot, store, registry, env);
    Ok(overview)
}

fn enrich_overview(
    overview: &mut Value,
    raw: &Value,
    snapshot: &Value,
    store: &UpdatesStore,
    registry: &RegistryCache,
    env: &ToolEnv,
) {
    let check_on = check_agents_enabled(snapshot);
    let disabled = disabled_agent_set(raw);

    let mut summaries: std::collections::HashMap<String, HarnessUpdateSummary> =
        std::collections::HashMap::new();

    if let Some(harnesses) = overview.get_mut("harnesses").and_then(Value::as_array_mut) {
        for row in harnesses {
            let Some(obj) = row.as_object_mut() else {
                continue;
            };
            let Some(hid) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
                continue;
            };
            let Some(spec) = find_harness(&hid) else {
                continue;
            };
            let meta = update_meta(spec.id);
            let installed = obj
                .get("installed")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let managed = obj.get("managed").and_then(Value::as_bool).unwrap_or(false);
            let package_installed = obj
                .get("packageInstalled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let auto_update = obj
                .get("autoUpdate")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let busy = obj.get("taskState").and_then(Value::as_str) == Some("running");
            let current_version = obj
                .get("version")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let summary = resolve_harness_update(
                spec,
                &meta,
                store.entries.get(spec.id),
                registry,
                env.is_windows,
                &env.arch,
                installed,
                managed,
                package_installed,
                auto_update,
                current_version.as_deref(),
                check_on,
            );
            let can_update = !disabled.contains(&hid)
                && !busy
                && summary.managed_update.is_some()
                && !summary.no_checksum;
            obj.insert("canUpdate".into(), Value::Bool(can_update));
            obj.insert(
                "updateVersion".into(),
                summary
                    .update_version
                    .clone()
                    .map_or(Value::Null, Value::String),
            );
            obj.insert("checked".into(), Value::Bool(summary.checked_at.is_some()));
            if summary.no_checksum {
                obj.insert("autoUpdate".into(), Value::Null);
            }
            summaries.insert(hid, summary);
        }
    }

    if let Some(agent_rows) = overview.get_mut("agents").and_then(Value::as_array_mut) {
        for row in agent_rows {
            let Some(obj) = row.as_object_mut() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str).map(ToOwned::to_owned) else {
                continue;
            };
            let Some(hid) = obj
                .get("harnessId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
            else {
                continue;
            };
            let Some(summary) = summaries.get(&hid) else {
                continue;
            };
            let row_disabled = obj
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || disabled.contains(&id);
            let busy = obj.get("taskState").and_then(Value::as_str) == Some("running");
            let can_update =
                !row_disabled && !busy && summary.managed_update.is_some() && !summary.no_checksum;
            let managed_ver = summary
                .managed_update
                .as_ref()
                .map(|u| Value::String(u.target_version.clone()))
                .unwrap_or(Value::Null);
            let downgrade = summary.managed_update.as_ref().is_some_and(|u| u.downgrade);

            obj.insert(
                "updateAvailable".into(),
                Value::Bool(summary.update_version.is_some()),
            );
            obj.insert(
                "updateVersion".into(),
                summary
                    .update_version
                    .clone()
                    .map_or(Value::Null, Value::String),
            );
            obj.insert("updateSkipped".into(), Value::Bool(summary.update_skipped));
            obj.insert(
                "updateCheckedAt".into(),
                summary.checked_at.map_or(Value::Null, Value::from),
            );
            obj.insert("canUpdate".into(), Value::Bool(can_update));
            obj.insert("managedUpdateVersion".into(), managed_ver);
            obj.insert("updateDowngrade".into(), Value::Bool(downgrade));
        }
    }
}

struct AgentContext {
    spec: &'static HarnessSpec,
    agent_name: String,
    disabled: bool,
    busy: bool,
    installed: bool,
    managed: bool,
    package_installed: bool,
    auto_update: bool,
    current_version: Option<String>,
}

fn find_agent_context(
    overview: &Value,
    raw: &Value,
    agent_id: &str,
) -> Result<AgentContext, &'static str> {
    let harness_id = harness_of(agent_id);
    let spec = find_harness(harness_id).ok_or("not_found")?;
    let disabled_set = disabled_agent_set(raw);

    let harness_row = overview
        .get("harnesses")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(harness_id))
        })
        .and_then(Value::as_object)
        .ok_or("not_found")?;

    let agent_row = overview
        .get("agents")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("id").and_then(Value::as_str) == Some(agent_id))
        })
        .and_then(Value::as_object);

    if !is_default_agent(agent_id) && agent_row.is_none() {
        return Err("not_found");
    }

    let agent_name = agent_row
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(spec.name)
        .to_owned();
    let disabled = agent_row
        .and_then(|a| a.get("disabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || disabled_set.contains(agent_id);
    let busy = agent_row
        .and_then(|a| a.get("taskState"))
        .and_then(Value::as_str)
        == Some("running")
        || harness_row.get("taskState").and_then(Value::as_str) == Some("running");
    let installed = harness_row
        .get("installed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let managed = harness_row
        .get("managed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let package_installed = harness_row
        .get("packageInstalled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let auto_update = harness_row
        .get("autoUpdate")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let current_version = harness_row
        .get("version")
        .and_then(Value::as_str)
        .or_else(|| {
            agent_row
                .and_then(|a| a.get("version"))
                .and_then(Value::as_str)
        })
        .map(ToOwned::to_owned);

    Ok(AgentContext {
        spec,
        agent_name,
        disabled,
        busy,
        installed,
        managed,
        package_installed,
        auto_update,
        current_version,
    })
}

struct ComputedUpdatePlan {
    wire: Value,
    eligible: bool,
    fingerprint: Option<String>,
    summary: HarnessUpdateSummary,
}

fn compute_update_plan(
    agent_id: &str,
    ctx: &AgentContext,
    store: &UpdatesStore,
    registry: &RegistryCache,
    snapshot: &Value,
    env: &ToolEnv,
) -> ComputedUpdatePlan {
    let meta = update_meta(ctx.spec.id);
    let summary = resolve_harness_update(
        ctx.spec,
        &meta,
        store.entries.get(ctx.spec.id),
        registry,
        env.is_windows,
        &env.arch,
        ctx.installed,
        ctx.managed,
        ctx.package_installed,
        ctx.auto_update,
        ctx.current_version.as_deref(),
        check_agents_enabled(snapshot),
    );
    let has_update = summary.managed_update.is_some() && !summary.no_checksum;
    let eligible = !ctx.disabled && !ctx.busy && has_update;
    let target_version = summary
        .managed_update
        .as_ref()
        .map(|u| u.target_version.clone());
    let adapter_version = summary
        .managed_update
        .as_ref()
        .map(|u| u.adapter_version.clone());
    let source_kind = summary
        .managed_update
        .as_ref()
        .map(|u| u.source_kind)
        .unwrap_or_else(|| {
            if follows_registry(ctx.spec, &meta) {
                "registry"
            } else if ctx.managed {
                "kettu"
            } else {
                "npm"
            }
        });
    let downgrade = summary.managed_update.as_ref().is_some_and(|u| u.downgrade);

    let fingerprint = if eligible {
        Some(fingerprint_of(&[
            "update",
            agent_id,
            ctx.current_version.as_deref().unwrap_or(""),
            target_version.as_deref().unwrap_or(""),
            adapter_version.as_deref().unwrap_or(""),
            source_kind,
            if downgrade { "true" } else { "false" },
        ]))
    } else {
        None
    };

    let wire = json!({
        "agentId": agent_id,
        "agentName": ctx.agent_name,
        "harnessName": ctx.spec.name,
        "eligible": eligible,
        "busy": ctx.busy,
        "currentVersion": ctx.current_version,
        "targetVersion": target_version,
        "adapterVersion": adapter_version,
        "packageName": ctx.spec.package_name(),
        "isSdk": ctx.spec.is_sdk(),
        "sourceKind": source_kind,
        "downgrade": downgrade,
        "skipped": summary.update_skipped,
        "fingerprint": fingerprint,
    });

    ComputedUpdatePlan {
        wire,
        eligible,
        fingerprint,
        summary,
    }
}

fn handle_agent_check_updates(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    env: &ToolEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    let store = load_updates_store(profile)?;
    let registry = load_registry_cache(profile)?;
    let overview = build_enriched_overview(profile, raw, snapshot, &store, &registry, env)?;
    Ok((overview, None))
}

fn handle_harness_auto_update(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    env: &ToolEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = require_harness_id(data)?;
    if data.len() != 3 {
        return Err("invalid_request");
    }
    let enabled = data
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;

    let store = load_updates_store(profile)?;
    let registry = load_registry_cache(profile)?;
    let overview = build_enriched_overview(profile, raw, snapshot, &store, &registry, env)?;
    let ctx = find_agent_context(&overview, raw, agent_id)?;
    if ctx.busy {
        return Err("session_busy");
    }

    let meta = update_meta(ctx.spec.id);
    let summary = resolve_harness_update(
        ctx.spec,
        &meta,
        store.entries.get(ctx.spec.id),
        &registry,
        env.is_windows,
        &env.arch,
        ctx.installed,
        ctx.managed,
        ctx.package_installed,
        ctx.auto_update,
        ctx.current_version.as_deref(),
        check_agents_enabled(snapshot),
    );
    if !ctx.managed || summary.no_checksum {
        return Err("unsupported_op");
    }

    let existing = raw
        .get("agentOverrides")
        .and_then(Value::as_object)
        .and_then(|o| o.get(agent_id))
        .and_then(Value::as_object)
        .and_then(|e| e.get("autoUpdate"))
        .and_then(Value::as_bool);
    if existing == Some(enabled) {
        return Ok((overview, None));
    }

    let (mut next_raw, next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let overrides = match next_raw.get_mut("agentOverrides") {
        Some(Value::Object(map)) => map,
        Some(_) => return Err(REQUEST_FAILED),
        None => {
            next_raw.insert("agentOverrides".into(), Value::Object(Map::new()));
            next_raw
                .get_mut("agentOverrides")
                .and_then(Value::as_object_mut)
                .ok_or(REQUEST_FAILED)?
        }
    };
    let entry = match overrides.get_mut(agent_id) {
        Some(Value::Object(map)) => map,
        Some(_) => return Err(REQUEST_FAILED),
        None => {
            overrides.insert(agent_id.to_owned(), Value::Object(Map::new()));
            overrides
                .get_mut(agent_id)
                .and_then(Value::as_object_mut)
                .ok_or(REQUEST_FAILED)?
        }
    };
    entry.insert("autoUpdate".into(), Value::Bool(enabled));

    let next_raw_val = Value::Object(next_raw);
    let next_snap_val = Value::Object(next_snap);
    write_settings_json(profile, &next_raw_val)?;

    let updated_overview = build_enriched_overview(
        profile,
        &next_raw_val,
        &next_snap_val,
        &store,
        &registry,
        env,
    )?;
    Ok((updated_overview, Some((next_raw_val, next_snap_val))))
}

fn handle_agent_update_plan(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    env: &ToolEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = require_agent_id(data)?;
    if data.len() != 2 {
        return Err("unexpected_field");
    }
    let store = load_updates_store(profile)?;
    let registry = load_registry_cache(profile)?;
    let overview = build_enriched_overview(profile, raw, snapshot, &store, &registry, env)?;
    let ctx = find_agent_context(&overview, raw, agent_id)?;
    let plan = compute_update_plan(agent_id, &ctx, &store, &registry, snapshot, env);
    Ok((plan.wire, None))
}

fn handle_agent_skip_update(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    env: &ToolEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = require_agent_id(data)?;
    if data.len() != 3 {
        return Err("invalid_request");
    }
    let fingerprint = data
        .get("fingerprint")
        .and_then(Value::as_str)
        .filter(|fp| is_valid_fingerprint(fp))
        .ok_or("invalid_request")?;

    let mut store = load_updates_store(profile)?;
    let registry = load_registry_cache(profile)?;
    let overview = build_enriched_overview(profile, raw, snapshot, &store, &registry, env)?;
    let ctx = find_agent_context(&overview, raw, agent_id)?;
    let plan = compute_update_plan(agent_id, &ctx, &store, &registry, snapshot, env);
    if !plan.eligible || plan.fingerprint.as_deref() != Some(fingerprint) {
        return Err("conflict");
    }

    let harness_id = ctx.spec.id;
    let managed_skip = plan.summary.managed_update.as_ref().map(|u| AdapterUpdate {
        adapter_version: u.adapter_version.clone(),
        cli_version: u.cli_version.clone(),
    });
    let cli_skip = plan.summary.cli_update.clone();

    let agents_obj = match store.raw_doc.get_mut("agents") {
        Some(Value::Object(map)) => map,
        _ => return Err(REQUEST_FAILED),
    };
    let entry_obj = match agents_obj.get_mut(harness_id) {
        Some(Value::Object(map)) => map,
        Some(_) => return Err(REQUEST_FAILED),
        None => {
            agents_obj.insert(harness_id.to_owned(), Value::Object(Map::new()));
            agents_obj
                .get_mut(harness_id)
                .and_then(Value::as_object_mut)
                .ok_or(REQUEST_FAILED)?
        }
    };
    if !entry_obj.contains_key("checkedAt") {
        entry_obj.insert(
            "checkedAt".into(),
            plan.summary.checked_at.map_or(Value::Null, Value::from),
        );
    }
    if !entry_obj.contains_key("attemptedAt") {
        entry_obj.insert(
            "attemptedAt".into(),
            Value::from(plan.summary.checked_at.unwrap_or_else(now_ms)),
        );
    }
    if !entry_obj.contains_key("latest") {
        entry_obj.insert("latest".into(), Value::Null);
    }
    if let Some(skip) = &managed_skip {
        entry_obj.insert("skipped".into(), skip.to_json());
    }
    if let Some(cli) = &cli_skip {
        entry_obj.insert("skippedCli".into(), Value::String(cli.clone()));
    }

    store.raw_doc.insert("version".into(), Value::from(1));
    save_updates_store(profile, &store.raw_doc)?;

    let reloaded = load_updates_store(profile)?;
    let updated_overview =
        build_enriched_overview(profile, raw, snapshot, &reloaded, &registry, env)?;
    Ok((updated_overview, None))
}

fn handle_agent_unskip_update(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    env: &ToolEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = require_agent_id(data)?;
    if data.len() != 2 {
        return Err("unexpected_field");
    }

    let mut store = load_updates_store(profile)?;
    let registry = load_registry_cache(profile)?;
    let overview = build_enriched_overview(profile, raw, snapshot, &store, &registry, env)?;
    let ctx = find_agent_context(&overview, raw, agent_id)?;
    let harness_id = ctx.spec.id;

    let mut changed = false;
    if let Some(agents_obj) = store
        .raw_doc
        .get_mut("agents")
        .and_then(Value::as_object_mut)
        && let Some(entry_obj) = agents_obj
            .get_mut(harness_id)
            .and_then(Value::as_object_mut)
    {
        if entry_obj.remove("skipped").is_some() {
            changed = true;
        }
        if entry_obj.remove("skippedCli").is_some() {
            changed = true;
        }
    }

    if !changed {
        return Ok((overview, None));
    }

    store.raw_doc.insert("version".into(), Value::from(1));
    save_updates_store(profile, &store.raw_doc)?;

    let reloaded = load_updates_store(profile)?;
    let updated_overview =
        build_enriched_overview(profile, raw, snapshot, &reloaded, &registry, env)?;
    Ok((updated_overview, None))
}

fn handle_agent_install_offer(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    env: &ToolEnv,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let agent_id = require_agent_id(data)?;
    if data.len() != 2 {
        return Err("unexpected_field");
    }

    let store = load_updates_store(profile)?;
    let registry = load_registry_cache(profile)?;
    let overview = build_enriched_overview(profile, raw, snapshot, &store, &registry, env)?;
    let ctx = find_agent_context(&overview, raw, agent_id)?;

    let package_missing = ctx.spec.package_name().is_some() && !ctx.package_installed;
    let missing = !ctx.installed || package_missing;
    let eligible = !ctx.disabled && !ctx.busy && missing;

    let routes = build_install_routes(agent_id, ctx.spec, &store, &registry, env);
    let wire = json!({
        "agentId": agent_id,
        "agentName": ctx.agent_name,
        "harnessName": ctx.spec.name,
        "eligible": eligible,
        "busy": ctx.busy,
        "routes": routes,
    });
    Ok((wire, None))
}

fn build_install_routes(
    agent_id: &str,
    spec: &HarnessSpec,
    store: &UpdatesStore,
    registry: &RegistryCache,
    env: &ToolEnv,
) -> Vec<Value> {
    if !spec.supported_on_platform(env.is_windows, &env.arch) {
        return Vec::new();
    }
    let meta = update_meta(spec.id);
    let reg_release = registry.release_for(spec, &meta, env.is_windows, &env.arch);
    let cached_version = reg_release.as_ref().map(|r| r.version.clone()).or_else(|| {
        store
            .entries
            .get(spec.id)
            .and_then(|e| e.latest.as_ref())
            .map(|l| l.adapter_version.clone())
    });

    let mut routes: Vec<(bool, &'static str, Value)> = Vec::new();

    // Kettu-managed copy route for non-CLI packages and uvx harnesses.
    match spec.launch {
        LaunchKind::Package {
            package,
            sdk: false,
            ..
        } if spec.cli_command.is_none() => {
            let needs = vec![
                json!({
                    "kind": "node",
                    "minimum": meta.requires_node,
                    "found": Value::Null,
                    "ok": env.node,
                }),
                json!({
                    "kind": "npm",
                    "minimum": Value::Null,
                    "found": Value::Null,
                    "ok": env.npm,
                }),
            ];
            let installable = env.node && env.npm;
            routes.push((
                true,
                "copy",
                make_wire_route(
                    agent_id,
                    "copy",
                    true,
                    true,
                    false,
                    installable,
                    "npm",
                    Some(package),
                    cached_version.as_deref(),
                    "npm",
                    needs,
                ),
            ));
        }
        LaunchKind::Uvx { package } => {
            let needs = vec![json!({
                "kind": "uv",
                "minimum": meta.requires_uv,
                "found": Value::Null,
                "ok": env.uvx,
            })];
            let installable = env.uvx;
            routes.push((
                true,
                "copy",
                make_wire_route(
                    agent_id,
                    "copy",
                    true,
                    true,
                    false,
                    installable,
                    "uvx",
                    Some(package),
                    cached_version.as_deref(),
                    "pypi",
                    needs,
                ),
            ));
        }
        _ => {}
    }

    // Kettu-managed archive route from cached registry metadata.
    if matches!(spec.launch, LaunchKind::Binary { .. })
        && let Some(rel) = reg_release.as_ref()
        && matches!(rel.kind, meta::RegistryReleaseKind::Archive { .. })
    {
        let source_kind = if follows_registry(spec, &meta) {
            "registry"
        } else {
            "vendor"
        };
        routes.push((
            true,
            "archive",
            make_wire_route(
                agent_id,
                "archive",
                true,
                true,
                false,
                true,
                "archive",
                Some(spec.name),
                Some(&rel.version),
                source_kind,
                Vec::new(),
            ),
        ));
    }

    // Safe vendor package-manager routes only (never shell scripts).
    if let Some(npm_pkg) = meta.npm
        && !(env.is_windows && meta.npm_unsupported_on_windows)
    {
        let same_package =
            matches!(spec.launch, LaunchKind::Package { package, .. } if package == npm_pkg);
        let mut needs = Vec::new();
        if same_package || (spec.cli_command.is_none() && meta.requires_node.is_some()) {
            needs.push(json!({
                "kind": "node",
                "minimum": meta.requires_node,
                "found": Value::Null,
                "ok": env.node,
            }));
        }
        needs.push(json!({
            "kind": "npm",
            "minimum": Value::Null,
            "found": Value::Null,
            "ok": env.npm,
        }));
        let available = env.npm;
        let installable = available
            && needs
                .iter()
                .all(|n| n.get("ok").and_then(Value::as_bool) == Some(true));
        routes.push((
            false,
            "npm",
            make_wire_route(
                agent_id,
                "npm",
                false,
                available,
                false,
                installable,
                "command",
                None,
                None,
                "npm",
                needs,
            ),
        ));
    }

    if meta.brew && !env.is_windows {
        routes.push((
            false,
            "brew",
            make_wire_route(
                agent_id,
                "brew",
                false,
                env.brew,
                false,
                env.brew,
                "command",
                None,
                None,
                "brew",
                Vec::new(),
            ),
        ));
    }

    if meta.winget && env.is_windows {
        routes.push((
            false,
            "winget",
            make_wire_route(
                agent_id,
                "winget",
                false,
                env.winget,
                false,
                env.winget,
                "command",
                None,
                None,
                "winget",
                Vec::new(),
            ),
        ));
    }

    routes.sort_by(|a, b| {
        b.0.cmp(&a.0).then_with(|| {
            let rank = |id: &str| match id {
                "copy" => 0,
                "archive" => 1,
                _ => 2,
            };
            rank(a.1).cmp(&rank(b.1))
        })
    });

    routes.into_iter().map(|(_, _, val)| val).collect()
}

#[allow(clippy::too_many_arguments)]
fn make_wire_route(
    agent_id: &str,
    id: &str,
    managed_by_kettu: bool,
    available: bool,
    first_start: bool,
    installable: bool,
    target_kind: &str,
    target_name: Option<&str>,
    version: Option<&str>,
    source_kind: &str,
    needs: Vec<Value>,
) -> Value {
    let fingerprint = fingerprint_of(&[
        "install",
        agent_id,
        id,
        target_kind,
        target_name.unwrap_or(""),
        version.unwrap_or(""),
        source_kind,
        if installable { "true" } else { "false" },
    ]);
    json!({
        "id": id,
        "managedByKettu": managed_by_kettu,
        "available": available,
        "firstStart": first_start,
        "installable": installable,
        "targetKind": target_kind,
        "targetName": target_name,
        "version": version,
        "sourceKind": source_kind,
        "sizeBytes": Value::Null,
        "sizePackageOnly": false,
        "needs": needs,
        "fingerprint": fingerprint,
    })
}
