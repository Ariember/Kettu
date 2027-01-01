//! Native desktop settings handlers for agent preferences:
//! `agentToggle`, `agentStartMode`, `agentRename`, `agentSetColor`,
//! `agentSetPinnedModels`, `agentAutoCompact`, and `agentSetAutoCompact`.

mod auto_compact;
mod config_files;
mod pinned;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde_json::{Map, Value, json};

use crate::desktop::agents;
use crate::desktop::agents::catalog::{
    AGENT_COLORS, AGENT_NAME_CHARS, START_MODE_CHARS, find_harness, harness_of, is_agent_id,
    is_default_agent, is_retired_harness, is_start_mode,
};

use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use super::utf16_len;

const INVALID_REQUEST: &str = "invalid_request";
const UNSUPPORTED_OP: &str = "unsupported_op";

/// Returns whether `action` is handled by this module.
pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "agentToggle"
            | "agentStartMode"
            | "agentRename"
            | "agentSetColor"
            | "agentSetPinnedModels"
            | "agentAutoCompact"
            | "agentSetAutoCompact"
    )
}

/// Executes an agent-preference `settings` service action.
///
/// Returns `Ok((response, next_state))` where `next_state` is
/// `Some((next_raw, next_snapshot))` only when `<profile>/settings.json` was
/// legitimately modified and persisted via `super::persist`.
pub(super) fn service(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let obj = data.as_object().ok_or(INVALID_REQUEST)?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !handles(action) {
        return Err(UNSUPPORTED_OP);
    }

    let agent_id = validate_agent_id(obj)?;

    match action {
        "agentToggle" => handle_agent_toggle(profile, raw, snapshot, obj, agent_id),
        "agentStartMode" => handle_agent_start_mode(profile, raw, snapshot, obj, agent_id),
        "agentRename" => handle_agent_rename(profile, raw, snapshot, obj, agent_id),
        "agentSetColor" => handle_agent_set_color(profile, raw, snapshot, obj, agent_id),
        "agentSetPinnedModels" => {
            pinned::handle_set_pinned_models(profile, raw, snapshot, obj, agent_id)
        }
        "agentAutoCompact" => auto_compact::handle_read(profile, raw, snapshot, obj, agent_id),
        "agentSetAutoCompact" => auto_compact::handle_write(profile, raw, snapshot, obj, agent_id),
        _ => Err(UNSUPPORTED_OP),
    }
}

fn validate_agent_id(data: &Map<String, Value>) -> Result<&str, &'static str> {
    let agent_id = data
        .get("agentId")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !is_agent_id(agent_id) || harness_of(agent_id) == "fake-agent" {
        return Err(INVALID_REQUEST);
    }
    Ok(agent_id)
}

fn validate_agent_name(value: &Value) -> Result<String, &'static str> {
    let raw = value.as_str().ok_or(INVALID_REQUEST)?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > AGENT_NAME_CHARS
        || trimmed
            .chars()
            .any(|c| (c as u32) < 0x20 || c == '\x7f' || c.is_control())
    {
        return Err(INVALID_REQUEST);
    }
    Ok(trimmed.to_owned())
}

fn bump_revision(snap: &mut Map<String, Value>) {
    let next_rev = snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    snap.insert("revision".into(), Value::from(next_rev));
}

fn settings_for_agents(raw: &Value, snapshot: &Value) -> Result<Value, &'static str> {
    let raw_obj = raw.as_object().ok_or(REQUEST_FAILED)?;
    let mut input = raw_obj.clone();

    let mut entries = Map::new();
    entries.insert("codex".into(), json!({ "enabled": true }));
    entries.insert("antigravity".into(), json!({ "enabled": true }));

    if let Some(ids) = raw_obj.get("detected").and_then(Value::as_array) {
        for id in ids.iter().filter_map(Value::as_str) {
            entries.insert(id.to_owned(), json!({ "enabled": true }));
        }
    }

    if let Some(overrides) = raw_obj.get("agentOverrides").and_then(Value::as_object) {
        for (id, entry) in overrides {
            if let Some(fields) = entry.as_object() {
                let slot = entries
                    .entry(id.clone())
                    .or_insert_with(|| Value::Object(Map::new()));
                if !slot.is_object() {
                    *slot = Value::Object(Map::new());
                }
                if let Some(slot_map) = slot.as_object_mut() {
                    for (key, value) in fields {
                        slot_map.insert(key.clone(), value.clone());
                    }
                }
            }
        }
    }

    if let Some(binaries) = raw_obj.get("agentBinaries").and_then(Value::as_object) {
        for (id, path) in binaries {
            let slot = entries
                .entry(id.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if !slot.is_object() {
                *slot = Value::Object(Map::new());
            }
            if let Some(slot_map) = slot.as_object_mut() {
                slot_map.insert("binaryPath".into(), path.clone());
            }
        }
    }

    input.insert("agents".into(), Value::Object(entries));
    if let Some(general) = snapshot.get("general") {
        input.insert("general".into(), general.clone());
    }
    Ok(Value::Object(input))
}

fn build_agents_overview(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
) -> Result<Value, &'static str> {
    let effective = settings_for_agents(raw, snapshot)?;
    agents::overview(profile, &effective).ok_or(REQUEST_FAILED)
}

fn read_disabled_agents(raw: &Value) -> Result<Vec<String>, &'static str> {
    match raw.get("disabledAgents") {
        None => Ok(Vec::new()),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let id = item.as_str().ok_or(REQUEST_FAILED)?;
                out.push(id.to_owned());
            }
            Ok(out)
        }
        Some(_) => Err(REQUEST_FAILED),
    }
}

fn handle_agent_toggle(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 3 {
        return Err(INVALID_REQUEST);
    }
    let enabled = data
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or(INVALID_REQUEST)?;

    let current = read_disabled_agents(raw)?;
    let mut next_disabled: Vec<String> = Vec::with_capacity(current.len() + 1);
    for id in &current {
        if id != agent_id && !next_disabled.contains(id) {
            next_disabled.push(id.clone());
        }
    }
    if !enabled {
        next_disabled.push(agent_id.to_owned());
    }

    if next_disabled == current {
        let overview = build_agents_overview(profile, raw, snapshot)?;
        return Ok((overview, None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    if next_disabled.is_empty() {
        next_raw.remove("disabledAgents");
    } else {
        next_raw.insert(
            "disabledAgents".into(),
            Value::Array(next_disabled.into_iter().map(Value::String).collect()),
        );
    }
    bump_revision(&mut next_snap);

    let next_raw_val = Value::Object(next_raw);
    let next_snap_val = Value::Object(next_snap);
    write_settings_json(profile, &next_raw_val)?;
    let overview = build_agents_overview(profile, &next_raw_val, &next_snap_val)?;
    Ok((overview, Some((next_raw_val, next_snap_val))))
}

fn handle_agent_start_mode(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let takes = find_harness(harness_of(agent_id))
        .map(|spec| spec.takes_start_mode)
        .unwrap_or(false);
    if data.len() != 3 || !takes || !data.contains_key("mode") {
        return Err(INVALID_REQUEST);
    }

    let next_mode: Option<String> = match data.get("mode") {
        Some(Value::Null) => None,
        Some(Value::String(s))
            if is_start_mode(agent_id, s)
                && utf16_len(s) <= START_MODE_CHARS
                && !s.contains('\0') =>
        {
            Some(s.clone())
        }
        _ => return Err(INVALID_REQUEST),
    };

    let current_map = match raw.get("startModes") {
        None => None,
        Some(Value::Object(m)) => Some(m),
        Some(_) => return Err(REQUEST_FAILED),
    };

    let unchanged = match (&next_mode, current_map.and_then(|m| m.get(agent_id))) {
        (None, None) => true,
        (Some(next), Some(Value::String(cur))) => cur == next,
        _ => false,
    };
    if unchanged {
        let overview = build_agents_overview(profile, raw, snapshot)?;
        return Ok((overview, None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let mut modes = match next_raw.remove("startModes") {
        None => Map::new(),
        Some(Value::Object(m)) => m,
        Some(_) => return Err(REQUEST_FAILED),
    };
    match next_mode {
        Some(mode) => {
            modes.insert(agent_id.to_owned(), Value::String(mode));
        }
        None => {
            modes.remove(agent_id);
        }
    }
    if !modes.is_empty() {
        next_raw.insert("startModes".into(), Value::Object(modes));
    }
    bump_revision(&mut next_snap);

    let next_raw_val = Value::Object(next_raw);
    let next_snap_val = Value::Object(next_snap);
    write_settings_json(profile, &next_raw_val)?;
    let overview = build_agents_overview(profile, &next_raw_val, &next_snap_val)?;
    Ok((overview, Some((next_raw_val, next_snap_val))))
}

fn handle_agent_rename(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 3 || !data.contains_key("name") {
        return Err(INVALID_REQUEST);
    }
    let shown = validate_agent_name(data.get("name").ok_or(INVALID_REQUEST)?)?;

    if is_default_agent(agent_id) {
        if find_harness(agent_id).is_none() || is_retired_harness(agent_id) {
            return Err(INVALID_REQUEST);
        }
        let existing_name = match raw.get("agentOverrides") {
            None => None,
            Some(Value::Object(overrides)) => match overrides.get(agent_id) {
                None => None,
                Some(Value::Object(entry)) => entry.get("name").and_then(Value::as_str),
                Some(_) => return Err(REQUEST_FAILED),
            },
            Some(_) => return Err(REQUEST_FAILED),
        };
        if existing_name == Some(shown.as_str()) {
            let overview = build_agents_overview(profile, raw, snapshot)?;
            return Ok((overview, None));
        }

        let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
        let overrides = next_raw
            .entry("agentOverrides".to_owned())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or(REQUEST_FAILED)?;
        let entry = overrides
            .entry(agent_id.to_owned())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or(REQUEST_FAILED)?;
        entry.insert("name".into(), Value::String(shown));
        bump_revision(&mut next_snap);

        let next_raw_val = Value::Object(next_raw);
        let next_snap_val = Value::Object(next_snap);
        write_settings_json(profile, &next_raw_val)?;
        let overview = build_agents_overview(profile, &next_raw_val, &next_snap_val)?;
        return Ok((overview, Some((next_raw_val, next_snap_val))));
    }

    let added = match raw.get("addedAgents") {
        None => return Err(INVALID_REQUEST),
        Some(Value::Array(arr)) => arr,
        Some(_) => return Err(REQUEST_FAILED),
    };
    let idx = added
        .iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        .ok_or(INVALID_REQUEST)?;
    let entry_obj = added[idx].as_object().ok_or(REQUEST_FAILED)?;
    if entry_obj.get("name").and_then(Value::as_str) == Some(shown.as_str()) {
        let overview = build_agents_overview(profile, raw, snapshot)?;
        return Ok((overview, None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_added = next_raw
        .get_mut("addedAgents")
        .and_then(Value::as_array_mut)
        .ok_or(REQUEST_FAILED)?;
    let target = next_added
        .get_mut(idx)
        .and_then(Value::as_object_mut)
        .ok_or(REQUEST_FAILED)?;
    target.insert("name".into(), Value::String(shown));
    bump_revision(&mut next_snap);

    let next_raw_val = Value::Object(next_raw);
    let next_snap_val = Value::Object(next_snap);
    write_settings_json(profile, &next_raw_val)?;
    let overview = build_agents_overview(profile, &next_raw_val, &next_snap_val)?;
    Ok((overview, Some((next_raw_val, next_snap_val))))
}

fn handle_agent_set_color(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 3 {
        return Err(INVALID_REQUEST);
    }
    let color = data
        .get("color")
        .and_then(Value::as_str)
        .ok_or(INVALID_REQUEST)?;
    if !AGENT_COLORS.contains(&color) || is_default_agent(agent_id) {
        return Err(INVALID_REQUEST);
    }

    let added = match raw.get("addedAgents") {
        None => return Err(INVALID_REQUEST),
        Some(Value::Array(arr)) => arr,
        Some(_) => return Err(REQUEST_FAILED),
    };
    let idx = added
        .iter()
        .position(|item| item.get("id").and_then(Value::as_str) == Some(agent_id))
        .ok_or(INVALID_REQUEST)?;
    let entry_obj = added[idx].as_object().ok_or(REQUEST_FAILED)?;
    if entry_obj.get("color").and_then(Value::as_str) == Some(color) {
        let overview = build_agents_overview(profile, raw, snapshot)?;
        return Ok((overview, None));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let next_added = next_raw
        .get_mut("addedAgents")
        .and_then(Value::as_array_mut)
        .ok_or(REQUEST_FAILED)?;
    let target = next_added
        .get_mut(idx)
        .and_then(Value::as_object_mut)
        .ok_or(REQUEST_FAILED)?;
    target.insert("color".into(), Value::String(color.to_owned()));
    bump_revision(&mut next_snap);

    let next_raw_val = Value::Object(next_raw);
    let next_snap_val = Value::Object(next_snap);
    write_settings_json(profile, &next_raw_val)?;
    let overview = build_agents_overview(profile, &next_raw_val, &next_snap_val)?;
    Ok((overview, Some((next_raw_val, next_snap_val))))
}
