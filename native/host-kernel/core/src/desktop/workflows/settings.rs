//! Local handler for `settings` service workflow actions:
//! - `workflowSettings` (read, or update when `change` is present)
//! - `updateWorkflowSettings` (update via `change` or direct patch fields)
//!
//! Mirrors `native/desktop/preview/live-workflow-settings.ts`,
//! `src/agent-host/validate/workflows.ts` (`workflowSettingsChange`), and
//! `src/agent-host/host.ts` (`workflowSettings`, `workflows.settings`,
//! `workflows.setSettings`).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::{CATALOG, harness_of, is_agent_id};
use crate::desktop::agents::{has_legacy_unmigrated_state, parse_settings, registered_agents};

use super::state::{
    AUTO_MODEL_ID_CHARS, AutoModelCandidate, MAX_AUTO_MODEL_POOL, MAX_WORKFLOWS_JSON_BYTES,
    NEEDS_HOST, WorkflowsFile, load_workflows_file, normalize_auto_model_pool, probe_safe_dir,
    read_checked_file_bytes, save_workflows_file, utf16_len, validate_profile_root,
    validate_raw_settings,
};

#[derive(Default)]
struct WorkflowSettingsChange {
    suggest: Option<bool>,
    auto_pick: BTreeMap<String, Option<bool>>,
    auto_model_pool: Option<Option<Vec<AutoModelCandidate>>>,
}

#[derive(Default)]
struct CachedAgentApiKey {
    account_is_api_key: bool,
    api_key_set: bool,
}

/// Handles `"workflowSettings"` and `"updateWorkflowSettings"` under the
/// desktop `"settings"` service.
pub(super) fn handle_settings_action(
    profile: &Path,
    raw: &Value,
    action: &str,
    obj: &Map<String, Value>,
) -> Result<Value, &'static str> {
    let change = match action {
        "workflowSettings" => {
            for key in obj.keys() {
                if key != "action" && key != "change" {
                    return Err("unexpected_field");
                }
            }
            match obj.get("change") {
                Some(change_val) => Some(parse_change(change_val)?),
                None => None,
            }
        }
        "updateWorkflowSettings" => {
            if let Some(change_val) = obj.get("change") {
                for key in obj.keys() {
                    if key != "action" && key != "change" {
                        return Err("unexpected_field");
                    }
                }
                Some(parse_change(change_val)?)
            } else {
                let mut patch_obj = Map::new();
                for (key, val) in obj {
                    if key == "action" {
                        continue;
                    }
                    patch_obj.insert(key.clone(), val.clone());
                }
                Some(parse_change(&Value::Object(patch_obj))?)
            }
        }
        _ => return Err(NEEDS_HOST),
    };

    let is_mutation = change.is_some();
    validate_raw_settings(raw, is_mutation)?;

    let parsed_settings = parse_settings(raw).map_err(|_| NEEDS_HOST)?;
    if has_legacy_unmigrated_state(profile, &parsed_settings) {
        return Err(NEEDS_HOST);
    }

    let cached_keys = load_agent_api_keys(profile)?;
    let mut file = load_workflows_file(profile)?;

    if let Some(patch) = change {
        apply_change(&mut file, patch);
        // Never return Err("needs_host") after starting a write.
        save_workflows_file(profile, &file)?;
    }

    Ok(project_workflow_settings(
        &parsed_settings,
        &cached_keys,
        &file,
    ))
}

fn parse_change(value: &Value) -> Result<WorkflowSettingsChange, &'static str> {
    let Some(obj) = value.as_object() else {
        return Err("invalid_request");
    };
    if obj.is_empty() {
        return Err("invalid_request");
    }
    let mut out = WorkflowSettingsChange::default();
    for (key, val) in obj {
        match key.as_str() {
            "suggest" => {
                let b = val.as_bool().ok_or("invalid_request")?;
                out.suggest = Some(b);
            }
            "autoPick" => {
                let picks = val.as_object().ok_or("invalid_request")?;
                if picks.len() > 64 {
                    return Err("invalid_request");
                }
                for (agent_id, allowed) in picks {
                    if !is_agent_id(agent_id) {
                        return Err("invalid_request");
                    }
                    let parsed = match allowed {
                        Value::Null => None,
                        Value::Bool(b) => Some(*b),
                        _ => return Err("invalid_request"),
                    };
                    out.auto_pick.insert(agent_id.clone(), parsed);
                }
            }
            "autoModelPool" => {
                out.auto_model_pool = Some(parse_model_pool(val)?);
            }
            _ => return Err("unexpected_field"),
        }
    }
    Ok(out)
}

fn parse_model_pool(value: &Value) -> Result<Option<Vec<AutoModelCandidate>>, &'static str> {
    if value.is_null() {
        return Ok(None);
    }
    let arr = value.as_array().ok_or("invalid_request")?;
    if arr.len() > MAX_AUTO_MODEL_POOL {
        return Err("invalid_request");
    }
    let mut items = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry.as_object().ok_or("invalid_request")?;
        if obj.len() != 2 {
            return Err("invalid_request");
        }
        let agent_id = obj
            .get("agentId")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if !is_agent_id(agent_id) {
            return Err("invalid_request");
        }
        let model = obj
            .get("model")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        if model.contains('\0') || model.trim().is_empty() || utf16_len(model) > AUTO_MODEL_ID_CHARS
        {
            return Err("invalid_request");
        }
        items.push(AutoModelCandidate {
            agent_id: agent_id.to_owned(),
            model: model.to_owned(),
        });
    }
    Ok(Some(normalize_auto_model_pool(&items)))
}

fn apply_change(file: &mut WorkflowsFile, change: WorkflowSettingsChange) {
    if let Some(suggest) = change.suggest {
        file.suggest = suggest;
    }
    for (agent_id, allowed) in change.auto_pick {
        match allowed {
            None => {
                file.auto_pick.agents.remove(&agent_id);
            }
            Some(on) => {
                file.auto_pick.agents.insert(agent_id, on);
            }
        }
    }
    if let Some(pool) = change.auto_model_pool {
        file.auto_pick.pool = pool.map(|list| normalize_auto_model_pool(&list));
    }
}

/// Reads `<profile>/state/agents.json` (version 1) solely for `account.kind`
/// and `apiKey` flags to match `this.workflowSettings()` in `src/agent-host/host.ts`.
fn load_agent_api_keys(profile: &Path) -> Result<HashMap<String, CachedAgentApiKey>, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(HashMap::new());
    }
    let state_dir = profile.join("state");
    if !probe_safe_dir(&state_dir)? {
        return Ok(HashMap::new());
    }
    let path = state_dir.join("agents.json");
    let Some((bytes, _)) = read_checked_file_bytes(&path, MAX_WORKFLOWS_JSON_BYTES)? else {
        return Ok(HashMap::new());
    };
    let text = String::from_utf8(bytes).map_err(|_| NEEDS_HOST)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let root: Value = serde_json::from_str(trimmed).map_err(|_| NEEDS_HOST)?;
    let obj = root.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(NEEDS_HOST);
    }
    let agents = obj
        .get("agents")
        .and_then(Value::as_object)
        .ok_or(NEEDS_HOST)?;
    let mut out = HashMap::new();
    for (id, raw) in agents {
        if !is_agent_id(id) {
            continue;
        }
        let Some(entry) = raw.as_object() else {
            continue;
        };
        let account_is_api_key = entry
            .get("account")
            .and_then(Value::as_object)
            .and_then(|a| a.get("kind"))
            .and_then(Value::as_str)
            == Some("api_key");
        let api_key_set = entry.get("apiKey").and_then(Value::as_bool) == Some(true);
        out.insert(
            id.clone(),
            CachedAgentApiKey {
                account_is_api_key,
                api_key_set,
            },
        );
    }
    Ok(out)
}

fn project_workflow_settings(
    parsed_settings: &crate::desktop::agents::ParsedSettings,
    cached_keys: &HashMap<String, CachedAgentApiKey>,
    file: &WorkflowsFile,
) -> Value {
    let reg = registered_agents(parsed_settings);

    // Preserve Node `agents.statuses()` slot order: built-in CATALOG order first,
    // followed by `addedAgents` in settings order.
    let mut ordered_ids: Vec<String> = Vec::new();
    for spec in CATALOG {
        if reg.contains_key(spec.id) && !parsed_settings.disabled_agents.contains(spec.id) {
            ordered_ids.push(spec.id.to_owned());
        }
    }
    for added in &parsed_settings.added_agents {
        if reg.contains_key(&added.id)
            && !parsed_settings.disabled_agents.contains(&added.id)
            && !ordered_ids.iter().any(|existing| existing == &added.id)
        {
            ordered_ids.push(added.id.clone());
        }
    }

    let agents: Vec<Value> = ordered_ids
        .into_iter()
        .filter(|id| {
            let h = harness_of(id);
            h != "fake-agent" && h != "external"
        })
        .map(|id| {
            let h = harness_of(&id);
            let cached = cached_keys.get(&id);
            // Matches src/agent-host/agents.ts line 9608: apiKey.set is only exposed
            // for deepseek, codebuddy, and glm; account.kind === 'api_key' applies to any.
            let api_key = cached.is_some_and(|c| {
                c.account_is_api_key
                    || (matches!(h, "deepseek" | "codebuddy" | "glm") && c.api_key_set)
            });
            let by_default = !api_key;
            let allowed = file
                .auto_pick
                .agents
                .get(&id)
                .copied()
                .unwrap_or(by_default);
            json!({
                "agentId": id,
                "allowed": allowed,
                "byDefault": by_default,
            })
        })
        .collect();

    let auto_model_pool = match &file.auto_pick.pool {
        None => Value::Null,
        Some(list) => Value::Array(list.iter().map(AutoModelCandidate::to_json).collect()),
    };

    json!({
        "suggest": file.suggest,
        "agents": agents,
        "autoModelPool": auto_model_pool,
    })
}
