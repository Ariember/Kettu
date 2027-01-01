//! Native Rust handlers for `agentAddSources`, `agentAdd`, `agentPickFolder`,
//! and `agentSetSharedConfig`.
//!
//! Mirrors `native/desktop/preview/live-settings.ts`, `live-agent-setup.ts`,
//! `live-agent-folders.ts`, and `src/host-services/agent-folders.ts` for safe
//! local registration, isolated config folders, Antigravity shared config
//! links, and profile-backed model provider setup without spawning external
//! installers or live UI.

mod folders;
mod providers;
mod setup;

#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::account::vault::{CredentialCipher, SystemCredentialCipher};
use crate::desktop::agents::catalog::{
    AGENT_COLORS, AGY_ISOLATION_MIN_VERSION, find_harness, harness_of, is_agent_id, is_harness_id,
    is_retired_harness,
};
use crate::desktop::agents::overview as agents_overview;

use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use super::{has_control_char, has_parent_segment, is_absolute_stored_path};

use folders::{
    SelectedFolder, added_agent_id, agent_agy_config_dir, assert_free, check_isolation,
    clear_selected_folder, consume_selected_folder, current_home_dir, detach_shared_agy_config,
    ensure_shared_agy_config, generate_selection_key, is_multi_agent_harness,
    is_shared_agy_config_linked, managed_agents_root, next_agent_color, peek_selected_folder,
    prepare_harness_folder, probe_agy_folder, probe_to_wire, selected_path, store_selected_folder,
    validate_agent_name,
};
use providers::list_source_options;
use setup::{
    apply_agent_proxy_patch, configure_added_agent, parse_agent_proxy_patch,
    project_network_proxy_for_overview, validate_setup,
};

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "agentAddSources" | "agentAdd" | "agentPickFolder" | "agentSetSharedConfig"
    )
}

pub(super) fn service(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let home = current_home_dir()?;
    service_with(profile, raw, snapshot, data, &home, &SystemCredentialCipher)
}

fn service_with(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
    home_dir: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "agentAddSources" => handle_add_sources(profile, obj),
        "agentPickFolder" => handle_pick_folder(profile, raw, obj, home_dir, cipher),
        "agentSetSharedConfig" => {
            handle_set_shared_config(profile, raw, snapshot, obj, home_dir, cipher)
        }
        "agentAdd" => handle_add_agent(profile, raw, snapshot, obj, home_dir, cipher),
        _ => Err("unsupported_op"),
    }
}

fn handle_add_sources(
    profile: &Path,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 1 {
        return Err("unexpected_field");
    }
    Ok((list_source_options(profile)?, None))
}

fn handle_pick_folder(
    profile: &Path,
    raw: &Value,
    data: &Map<String, Value>,
    home_dir: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 3 || !data.contains_key("harnessId") || !data.contains_key("path") {
        return Err("invalid_request");
    }
    let harness = data
        .get("harnessId")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !is_multi_agent_harness(harness) {
        return Err("invalid_request");
    }
    let spec = find_harness(harness).ok_or("invalid_request")?;

    // Clear any previous host selection before re-checking so a failed pick leaves none.
    clear_selected_folder(profile);

    assert_harness_pick_allowed(profile, raw, spec.id, cipher)?;

    let raw_path = data
        .get("path")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let (canon_path, identity) = selected_path(raw_path)?;
    let root = managed_agents_root(home_dir);
    assert_free(raw, spec.id, &canon_path, &root, home_dir)?;
    check_isolation(&canon_path, spec.id, home_dir)?;

    let probe = if spec.id == "antigravity" {
        Some(probe_agy_folder(&canon_path))
    } else {
        None
    };

    let key = generate_selection_key()?;
    store_selected_folder(
        profile,
        SelectedFolder {
            key: key.clone(),
            harness: spec.id,
            path: canon_path,
            identity,
        },
    );

    Ok((
        json!({
            "key": key,
            "probe": probe_to_wire(probe),
        }),
        None,
    ))
}

fn handle_set_shared_config(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    home_dir: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 3 || !data.contains_key("agentId") || !data.contains_key("shared") {
        return Err("invalid_request");
    }
    let agent_id = data
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !is_agent_id(agent_id) || harness_of(agent_id) != "antigravity" || agent_id == "antigravity"
    {
        return Err("invalid_request");
    }
    let shared = data
        .get("shared")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let added = next_raw
        .get_mut("addedAgents")
        .and_then(Value::as_array_mut)
        .ok_or("not_found")?;
    let entry = added
        .iter_mut()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        .ok_or("not_found")?;
    let entry_obj = entry.as_object_mut().ok_or(REQUEST_FAILED)?;
    let config_dir_str = entry_obj
        .get("configDir")
        .and_then(Value::as_str)
        .ok_or("operation_restricted")?
        .to_owned();
    if config_dir_str.is_empty()
        || has_control_char(&config_dir_str)
        || !is_absolute_stored_path(&config_dir_str)
        || has_parent_segment(&config_dir_str)
    {
        return Err("operation_restricted");
    }

    let config_path = Path::new(&config_dir_str);
    check_isolation(config_path, "antigravity", home_dir)?;

    if shared {
        entry_obj.insert("sharedConfig".to_owned(), Value::Bool(true));
    } else {
        entry_obj.remove("sharedConfig");
    }

    let next_rev = next_snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_snap.insert("revision".to_owned(), Value::from(next_rev));

    let next_raw_val = Value::Object(next_raw);
    let before = is_shared_agy_config_linked(config_path, home_dir);

    if before == shared {
        write_settings_json(profile, &next_raw_val)?;
    } else {
        let backup_path = if shared {
            ensure_shared_agy_config(config_path, home_dir)?
        } else {
            detach_shared_agy_config(config_path, home_dir, true)?;
            None
        };
        if let Err(err) = write_settings_json(profile, &next_raw_val) {
            if before {
                let _ = ensure_shared_agy_config(config_path, home_dir);
            } else {
                let _ = detach_shared_agy_config(config_path, home_dir, false);
                if let Some(backup) = backup_path {
                    let _ = fs::rename(backup, agent_agy_config_dir(config_path));
                }
            }
            return Err(err);
        }
    }

    let overview = build_agents_overview(profile, &next_raw_val, cipher).ok_or(REQUEST_FAILED)?;
    Ok((overview, Some((next_raw_val, Value::Object(next_snap)))))
}

fn handle_add_agent(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    home_dir: &Path,
    cipher: &dyn CredentialCipher,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let harness = data
        .get("harnessId")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let mode = data
        .get("mode")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    if !is_harness_id(harness)
        || harness == "fake-agent"
        || is_retired_harness(harness)
        || !matches!(mode, "default" | "new")
    {
        return Err("invalid_request");
    }
    let spec = find_harness(harness).ok_or("invalid_request")?;
    let adding = mode == "new";

    assert_harness_add_allowed(profile, raw, spec.id, adding, cipher)?;
    let validated_setup = validate_setup(profile, spec.id, adding, data.get("setup"))?;

    let (agent_id, login, config_dir, next_raw_val, next_snap_val) = if !adding {
        if data.keys().any(|k| {
            !matches!(
                k.as_str(),
                "action" | "harnessId" | "mode" | "proxy" | "setup"
            )
        }) {
            return Err("invalid_request");
        }
        let proxy_patch = match data.get("proxy") {
            Some(proxy_val) => Some(parse_agent_proxy_patch(raw, spec.id, proxy_val, cipher)?),
            None => None,
        };

        let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
        {
            let overrides = ensure_object_mut(&mut next_raw, "agentOverrides");
            let entry = ensure_object_mut(overrides, spec.id);
            entry.insert("enabled".to_owned(), Value::Bool(true));
            entry.insert("hidden".to_owned(), Value::Bool(false));
        }
        if let Some(patch) = proxy_patch {
            apply_agent_proxy_patch(&mut next_raw, spec.id, patch);
        }
        let next_rev = next_snap
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_add(1);
        next_snap.insert("revision".to_owned(), Value::from(next_rev));

        let next_raw_val = Value::Object(next_raw);
        write_settings_json(profile, &next_raw_val)?;
        (
            spec.id.to_owned(),
            false,
            None,
            next_raw_val,
            Value::Object(next_snap),
        )
    } else {
        if !is_multi_agent_harness(spec.id) {
            return Err("invalid_request");
        }
        if data.keys().any(|k| {
            !matches!(
                k.as_str(),
                "action"
                    | "harnessId"
                    | "mode"
                    | "name"
                    | "folderKey"
                    | "sharedConfig"
                    | "color"
                    | "proxy"
                    | "setup"
            )
        }) {
            return Err("invalid_request");
        }

        let color = match data.get("color") {
            None => None,
            Some(val) => {
                let s = val.as_str().ok_or("invalid_request")?;
                if !AGENT_COLORS.contains(&s) {
                    return Err("invalid_request");
                }
                Some(s)
            }
        };
        let shared_config = match data.get("sharedConfig") {
            None => false,
            Some(Value::Bool(b)) if spec.id == "antigravity" => *b,
            Some(_) => return Err("invalid_request"),
        };
        let name = validate_agent_name(data.get("name"))?;

        let chosen = match data.get("folderKey") {
            None => None,
            Some(key_val) => {
                let requested_key = key_val.as_str().ok_or("operation_restricted")?;
                let stored = peek_selected_folder(profile).ok_or("operation_restricted")?;
                if stored.key != requested_key || stored.harness != spec.id {
                    return Err("operation_restricted");
                }
                Some(stored)
            }
        };

        let existing_added: Vec<Value> = raw
            .get("addedAgents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let taken_ids: Vec<String> = existing_added
            .iter()
            .filter_map(|a| a.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let candidate_id = added_agent_id(spec.id, &name, &taken_ids);

        let proxy_patch = match data.get("proxy") {
            Some(proxy_val) => Some(parse_agent_proxy_patch(
                raw,
                &candidate_id,
                proxy_val,
                cipher,
            )?),
            None => None,
        };

        let root = managed_agents_root(home_dir);
        let (target_path, created) = if let Some(ref sel) = chosen {
            let sel_str = sel.path.to_str().ok_or("conflict")?;
            let (rechecked_path, rechecked_id) = selected_path(sel_str).map_err(|_| "conflict")?;
            let current_stored = peek_selected_folder(profile).ok_or("conflict")?;
            if current_stored.key != sel.key
                || rechecked_path != sel.path
                || rechecked_id != sel.identity
            {
                return Err("conflict");
            }
            (sel.path.clone(), false)
        } else {
            (root.join(&candidate_id), true)
        };

        assert_free(raw, spec.id, &target_path, &root, home_dir)?;
        check_isolation(&target_path, spec.id, home_dir)?;

        let login = spec.id == "antigravity"
            && (chosen.is_none() || !probe_agy_folder(&target_path).usable);

        let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
        prepare_harness_folder(&target_path, spec.id, created)?;

        let config_dir_str = target_path.to_str().ok_or(REQUEST_FAILED)?.to_owned();
        let chosen_color = color.unwrap_or_else(|| next_agent_color(&existing_added));

        let mut new_entry = Map::new();
        new_entry.insert("id".to_owned(), Value::String(candidate_id.clone()));
        new_entry.insert("name".to_owned(), Value::String(name));
        new_entry.insert("configDir".to_owned(), Value::String(config_dir_str));
        new_entry.insert("created".to_owned(), Value::Bool(created));
        new_entry.insert("color".to_owned(), Value::String(chosen_color.to_owned()));
        if spec.id == "antigravity" && shared_config {
            new_entry.insert("sharedConfig".to_owned(), Value::Bool(true));
        }

        {
            let added_arr = next_raw
                .entry("addedAgents".to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            if !added_arr.is_array() {
                *added_arr = Value::Array(Vec::new());
            }
            added_arr
                .as_array_mut()
                .expect("array inserted above")
                .push(Value::Object(new_entry));
        }
        if let Some(patch) = proxy_patch {
            apply_agent_proxy_patch(&mut next_raw, &candidate_id, patch);
        }

        let next_rev = next_snap
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .saturating_add(1);
        next_snap.insert("revision".to_owned(), Value::from(next_rev));

        let next_raw_val = Value::Object(next_raw);

        if spec.id == "antigravity" {
            let before = is_shared_agy_config_linked(&target_path, home_dir);
            let backup_path = if before != shared_config {
                if shared_config {
                    ensure_shared_agy_config(&target_path, home_dir)?
                } else {
                    detach_shared_agy_config(&target_path, home_dir, true)?;
                    None
                }
            } else {
                None
            };
            if let Err(err) = write_settings_json(profile, &next_raw_val) {
                if before != shared_config {
                    if before {
                        let _ = ensure_shared_agy_config(&target_path, home_dir);
                    } else {
                        let _ = detach_shared_agy_config(&target_path, home_dir, false);
                        if let Some(backup) = backup_path {
                            let _ = fs::rename(backup, agent_agy_config_dir(&target_path));
                        }
                    }
                }
                return Err(err);
            }
        } else {
            write_settings_json(profile, &next_raw_val)?;
        }

        if let Some(sel) = chosen {
            consume_selected_folder(profile, &sel.key);
        }

        (
            candidate_id,
            login,
            Some(target_path),
            next_raw_val,
            Value::Object(next_snap),
        )
    };

    let setup_issue = configure_added_agent(
        profile,
        &agent_id,
        spec.id,
        config_dir.as_deref(),
        &validated_setup,
    );
    let overview = build_agents_overview(profile, &next_raw_val, cipher);
    let issue = setup_issue.or_else(|| overview.is_none().then_some("overview"));

    Ok((
        json!({
            "agentId": agent_id,
            "login": login,
            "issue": issue,
            "overview": overview,
        }),
        Some((next_raw_val, next_snap_val)),
    ))
}

fn registered_settings_for_overview(raw: &Value, cipher: &dyn CredentialCipher) -> Value {
    let mut input = raw.clone();
    let mut entries = json!({
        "codex": { "enabled": true },
        "antigravity": { "enabled": true }
    });
    if let Some(ids) = input.get("detected").and_then(Value::as_array) {
        for id in ids.iter().filter_map(Value::as_str) {
            entries[id] = json!({ "enabled": true });
        }
    }
    if let Some(overrides) = input.get("agentOverrides").and_then(Value::as_object) {
        for (id, entry) in overrides {
            if let Some(fields) = entry.as_object() {
                for (key, value) in fields {
                    entries[id][key] = value.clone();
                }
            }
        }
    }
    if let Some(binaries) = input.get("agentBinaries").and_then(Value::as_object) {
        for (id, path) in binaries {
            entries[id]["binaryPath"] = path.clone();
        }
    }
    input["agents"] = entries;

    if let Some(networks) = input.get("agentNetworks").and_then(Value::as_object) {
        let mut proxies = Map::new();
        for (id, net) in networks {
            if let Some(projected) = project_network_proxy_for_overview(net, cipher) {
                proxies.insert(id.clone(), projected);
            }
        }
        if !proxies.is_empty() {
            input["agentProxies"] = Value::Object(proxies);
        }
    }

    input
}

fn build_agents_overview(
    profile: &Path,
    raw: &Value,
    cipher: &dyn CredentialCipher,
) -> Option<Value> {
    agents_overview(profile, &registered_settings_for_overview(raw, cipher))
}

fn assert_harness_pick_allowed(
    profile: &Path,
    raw: &Value,
    harness: &str,
    cipher: &dyn CredentialCipher,
) -> Result<(), &'static str> {
    let registered = registered_settings_for_overview(raw, cipher);
    let entry = &registered["agents"][harness];
    if entry.get("uninstalled") == Some(&Value::Bool(true)) {
        return Err("agent_unavailable");
    }
    let ov = agents_overview(profile, &registered).ok_or("agent_unavailable")?;
    let row = ov
        .get("harnesses")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(harness))
        })
        .ok_or("agent_unavailable")?;
    if harness == "antigravity"
        && let Some(ver) = row.get("version").and_then(Value::as_str)
        && !version_at_least(ver, AGY_ISOLATION_MIN_VERSION)
    {
        return Err("agent_unavailable");
    }
    Ok(())
}

fn assert_harness_add_allowed(
    profile: &Path,
    raw: &Value,
    harness: &str,
    adding: bool,
    cipher: &dyn CredentialCipher,
) -> Result<(), &'static str> {
    let registered = registered_settings_for_overview(raw, cipher);
    let entry = &registered["agents"][harness];
    let uninstalled = entry.get("uninstalled") == Some(&Value::Bool(true));
    let hidden = entry.get("hidden") == Some(&Value::Bool(true));
    let enabled = entry.get("enabled") == Some(&Value::Bool(true));
    if uninstalled {
        return Err("agent_unavailable");
    }
    let ov = agents_overview(profile, &registered).ok_or("agent_unavailable")?;
    let row = ov
        .get("harnesses")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|r| r.get("id").and_then(Value::as_str) == Some(harness))
        })
        .ok_or("agent_unavailable")?;
    if row.get("installed") != Some(&Value::Bool(true)) {
        return Err("agent_unavailable");
    }
    if adding {
        if !is_multi_agent_harness(harness) {
            return Err("agent_unavailable");
        }
        if harness == "antigravity"
            && let Some(ver) = row.get("version").and_then(Value::as_str)
            && !version_at_least(ver, AGY_ISOLATION_MIN_VERSION)
        {
            return Err("agent_unavailable");
        }
    } else if enabled && !hidden {
        return Err("agent_unavailable");
    }
    Ok(())
}

fn version_at_least(version: &str, min: &str) -> bool {
    let parse = |s: &str| -> Vec<u64> {
        s.trim()
            .trim_start_matches(['v', 'V'])
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .filter_map(|part| part.parse::<u64>().ok())
            .collect()
    };
    let a = parse(version);
    let b = parse(min);
    if a.is_empty() || b.is_empty() {
        return true;
    }
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        match av.cmp(&bv) {
            Ordering::Less => return false,
            Ordering::Greater => return true,
            Ordering::Equal => {}
        }
    }
    true
}

fn ensure_object_mut<'a>(
    parent: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    let entry = parent
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().expect("object inserted above")
}
