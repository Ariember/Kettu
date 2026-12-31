//! Local multi-host workspace CRUD actions stored in `<profile>/settings.json`
//! under `hostWorkspaces`.
//!
//! Mirrors `native/desktop/preview/live-host-workspaces.ts` and
//! `src/shared/host-workspaces.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::persist::{REQUEST_FAILED, prepare_raw_for_write, write_settings_json};
use super::{
    MAX_HOST_WORKSPACE_HOSTS, MAX_HOST_WORKSPACE_NAME_CHARS, MAX_HOST_WORKSPACES,
    is_host_workspace_host_id, is_host_workspace_id, utf16_len,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct HostWorkspace {
    id: String,
    name: String,
    host_ids: Vec<String>,
}

impl HostWorkspace {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "hostIds": self.host_ids,
        })
    }
}

pub(super) fn is_workspace_action(action: &str) -> bool {
    matches!(
        action,
        "hostWorkspaces"
            | "hostWorkspaceCreate"
            | "hostWorkspaceRename"
            | "hostWorkspaceToggleMember"
            | "hostWorkspaceSetMembers"
            | "hostWorkspaceReorder"
            | "hostWorkspaceDelete"
    )
}

fn only(data: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in data.keys() {
        if key != "action" && !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn normalize_workspace_name(raw: &str) -> String {
    // Match JS:
    // raw.replace(/[\r\n\t\u2028\u2029]+/g, ' ')
    //    .replace(/\p{Cc}+/gu, '')
    //    .replace(/\s+/g, ' ')
    //    .trim()
    let mut cleaned = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t' | '\u{2028}' | '\u{2029}') || ch.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else if ch.is_control() {
            continue;
        } else {
            cleaned.push(ch);
            prev_space = false;
        }
    }
    let trimmed = cleaned.trim();
    if utf16_len(trimmed) <= MAX_HOST_WORKSPACE_NAME_CHARS {
        return trimmed.to_owned();
    }
    let mut out = String::new();
    let mut units = 0usize;
    for ch in trimmed.chars() {
        let len = ch.len_utf16();
        if units + len > MAX_HOST_WORKSPACE_NAME_CHARS {
            break;
        }
        out.push(ch);
        units += len;
    }
    out.trim().to_owned()
}

fn normalize_host_ids(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let trimmed = item.trim();
        if !is_host_workspace_host_id(trimmed) || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        out.push(trimmed.to_owned());
        if out.len() >= MAX_HOST_WORKSPACE_HOSTS {
            break;
        }
    }
    out
}

fn sanitize_host_workspaces(raw: Option<&Value>) -> Vec<HostWorkspace> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_host_workspace_id(id) || !seen_ids.insert(id.to_owned()) {
            continue;
        }
        let Some(raw_name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let name = normalize_workspace_name(raw_name);
        if name.is_empty() {
            continue;
        }
        let raw_hosts: Vec<String> = obj
            .get("hostIds")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let host_ids = normalize_host_ids(&raw_hosts);
        out.push(HostWorkspace {
            id: id.to_owned(),
            name,
            host_ids,
        });
        if out.len() >= MAX_HOST_WORKSPACES {
            break;
        }
    }
    out
}

fn require_workspace_id(value: Option<&Value>) -> Result<String, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_host_workspace_id(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn require_workspace_name(value: Option<&Value>) -> Result<String, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    let normalized = normalize_workspace_name(s);
    if normalized.is_empty() {
        return Err("invalid_request");
    }
    Ok(normalized)
}

fn require_host_id(value: Option<&Value>) -> Result<String, &'static str> {
    let s = value.and_then(Value::as_str).ok_or("invalid_request")?;
    if !is_host_workspace_host_id(s) {
        return Err("invalid_request");
    }
    Ok(s.to_owned())
}

fn require_non_empty_host_ids(value: Option<&Value>) -> Result<Vec<String>, &'static str> {
    let arr = value.and_then(Value::as_array).ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > MAX_HOST_WORKSPACE_HOSTS {
        return Err("invalid_request");
    }
    let mut raw = Vec::with_capacity(arr.len());
    for item in arr {
        raw.push(require_host_id(Some(item))?);
    }
    let normalized = normalize_host_ids(&raw);
    if normalized.is_empty() || normalized.len() > MAX_HOST_WORKSPACE_HOSTS {
        return Err("invalid_request");
    }
    Ok(normalized)
}

fn parse_optional_revision(value: Option<&Value>) -> Result<Option<u64>, &'static str> {
    let Some(v) = value else {
        return Ok(None);
    };
    let rev = if let Some(u) = v.as_u64() {
        u
    } else if let Some(f) = v.as_f64()
        && f.is_finite()
        && f.fract() == 0.0
        && f >= 1.0
        && f <= 9_007_199_254_740_991.0
    {
        f as u64
    } else {
        return Err("invalid_request");
    };
    if rev < 1 {
        return Err("invalid_request");
    }
    Ok(Some(rev))
}

fn generate_workspace_id(existing: &[HostWorkspace]) -> Result<String, &'static str> {
    for _ in 0..8 {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
        // RFC 4122 v4 UUID matching JS randomUUID().
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let id = format!(
            "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
            bytes[0],
            bytes[1],
            bytes[2],
            bytes[3],
            bytes[4],
            bytes[5],
            bytes[6],
            bytes[7],
            bytes[8],
            bytes[9],
            bytes[10],
            bytes[11],
            bytes[12],
            bytes[13],
            bytes[14],
            bytes[15],
        );
        if !existing.iter().any(|ws| ws.id == id) {
            return Ok(id);
        }
    }
    Err(REQUEST_FAILED)
}

fn workspaces_revision(snapshot: &Value) -> u64 {
    snapshot
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1)
}

fn wire_snapshot(
    revision: u64,
    workspaces: &[HostWorkspace],
    added_id: Option<&str>,
    removed_id: Option<&str>,
) -> Value {
    let mut obj = Map::new();
    obj.insert("revision".into(), Value::from(revision));
    obj.insert(
        "workspaces".into(),
        Value::Array(workspaces.iter().map(HostWorkspace::to_json).collect()),
    );
    if let Some(id) = added_id {
        obj.insert("addedId".into(), Value::String(id.to_owned()));
    }
    if let Some(id) = removed_id {
        obj.insert("removedId".into(), Value::String(id.to_owned()));
    }
    Value::Object(obj)
}

pub(super) fn handle_workspace_action(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    action: &str,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if action == "hostWorkspaces" {
        only(data, &[])?;
        let current = sanitize_host_workspaces(raw.get("hostWorkspaces"));
        return Ok((
            wire_snapshot(workspaces_revision(snapshot), &current, None, None),
            None,
        ));
    }

    let (mut next_raw, mut next_snap) = prepare_raw_for_write(profile, raw, snapshot)?;
    let latest = sanitize_host_workspaces(next_raw.get("hostWorkspaces"));
    let current_rev = workspaces_revision(snapshot);

    let (changed_list, added_id, removed_id): (
        Option<Vec<HostWorkspace>>,
        Option<String>,
        Option<String>,
    ) = match action {
        "hostWorkspaceCreate" => {
            only(data, &["name", "hostIds"])?;
            let name = require_workspace_name(data.get("name"))?;
            let host_ids = require_non_empty_host_ids(data.get("hostIds"))?;
            if latest.len() >= MAX_HOST_WORKSPACES {
                return Err("operation_restricted");
            }
            let id = generate_workspace_id(&latest)?;
            let mut next = latest.clone();
            next.push(HostWorkspace {
                id: id.clone(),
                name,
                host_ids,
            });
            (Some(next), Some(id), None)
        }
        "hostWorkspaceRename" => {
            only(data, &["id", "name"])?;
            let id = require_workspace_id(data.get("id"))?;
            let name = require_workspace_name(data.get("name"))?;
            let Some(pos) = latest.iter().position(|ws| ws.id == id) else {
                return Err("not_found");
            };
            if latest[pos].name == name {
                (None, None, None)
            } else {
                let mut next = latest.clone();
                next[pos].name = name;
                (Some(next), None, None)
            }
        }
        "hostWorkspaceToggleMember" => {
            only(data, &["id", "hostId", "included"])?;
            let id = require_workspace_id(data.get("id"))?;
            let host_id = require_host_id(data.get("hostId"))?;
            let included = data
                .get("included")
                .and_then(Value::as_bool)
                .ok_or("invalid_request")?;
            let Some(pos) = latest.iter().position(|ws| ws.id == id) else {
                return Err("not_found");
            };
            let has = latest[pos].host_ids.iter().any(|h| h == &host_id);
            if included && !has && latest[pos].host_ids.len() >= MAX_HOST_WORKSPACE_HOSTS {
                return Err("operation_restricted");
            }
            if included == has {
                if !included && latest[pos].host_ids.is_empty() {
                    return Err("operation_restricted");
                }
                (None, None, None)
            } else {
                let mut next = latest.clone();
                if included {
                    next[pos].host_ids.push(host_id);
                    next[pos].host_ids = normalize_host_ids(&next[pos].host_ids);
                } else {
                    next[pos].host_ids.retain(|h| h != &host_id);
                    if next[pos].host_ids.is_empty() {
                        return Err("operation_restricted");
                    }
                }
                (Some(next), None, None)
            }
        }
        "hostWorkspaceSetMembers" => {
            only(data, &["id", "hostIds"])?;
            let id = require_workspace_id(data.get("id"))?;
            let host_ids = require_non_empty_host_ids(data.get("hostIds"))?;
            let Some(pos) = latest.iter().position(|ws| ws.id == id) else {
                return Err("not_found");
            };
            if latest[pos].host_ids == host_ids {
                (None, None, None)
            } else {
                let mut next = latest.clone();
                next[pos].host_ids = host_ids;
                (Some(next), None, None)
            }
        }
        "hostWorkspaceReorder" => {
            only(data, &["ids"])?;
            let raw_ids = data
                .get("ids")
                .and_then(Value::as_array)
                .ok_or("invalid_request")?;
            if raw_ids.len() > MAX_HOST_WORKSPACES {
                return Err("invalid_request");
            }
            let mut ids = Vec::with_capacity(raw_ids.len());
            let mut seen = HashSet::with_capacity(raw_ids.len());
            for item in raw_ids {
                let id = require_workspace_id(Some(item))?;
                if !seen.insert(id.clone()) {
                    return Err("invalid_request");
                }
                ids.push(id);
            }
            if ids.len() != latest.len() {
                return Err("conflict");
            }
            let by_id: HashMap<&str, &HostWorkspace> =
                latest.iter().map(|ws| (ws.id.as_str(), ws)).collect();
            let mut next = Vec::with_capacity(ids.len());
            for id in &ids {
                let found = by_id.get(id.as_str()).ok_or("conflict")?;
                next.push((*found).clone());
            }
            if next.iter().zip(latest.iter()).all(|(a, b)| a.id == b.id) {
                (None, None, None)
            } else {
                (Some(next), None, None)
            }
        }
        "hostWorkspaceDelete" => {
            only(data, &["id", "confirmed", "expectedRevision"])?;
            let id = require_workspace_id(data.get("id"))?;
            let expected_revision = parse_optional_revision(data.get("expectedRevision"))?;
            if data.get("confirmed") != Some(&Value::Bool(true)) {
                return Err("operation_restricted");
            }
            if let Some(expected) = expected_revision
                && expected != current_rev
            {
                return Err("conflict");
            }
            if !latest.iter().any(|ws| ws.id == id) {
                return Err("not_found");
            }
            let next: Vec<HostWorkspace> =
                latest.iter().filter(|ws| ws.id != id).cloned().collect();
            (Some(next), None, Some(id))
        }
        _ => return Err("invalid_request"),
    };

    let Some(next_list) = changed_list else {
        return Ok((
            wire_snapshot(
                current_rev,
                &latest,
                added_id.as_deref(),
                removed_id.as_deref(),
            ),
            None,
        ));
    };

    if next_list.is_empty() {
        next_raw.remove("hostWorkspaces");
    } else {
        next_raw.insert(
            "hostWorkspaces".into(),
            Value::Array(next_list.iter().map(HostWorkspace::to_json).collect()),
        );
    }

    let next_settings_rev = next_snap
        .get("revision")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .saturating_add(1);
    next_snap.insert("revision".into(), Value::from(next_settings_rev));

    let next_raw_val = Value::Object(next_raw);
    write_settings_json(profile, &next_raw_val)?;

    let next_snap_val = Value::Object(next_snap);
    let response = wire_snapshot(
        workspaces_revision(&next_snap_val),
        &next_list,
        added_id.as_deref(),
        removed_id.as_deref(),
    );
    Ok((response, Some((next_raw_val, next_snap_val))))
}
