//! Persistence and readback for `agentSetPinnedModels` in
//! `<profile>/state/agent-options.json`.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::MAX_PINNED_MODELS;

use super::super::persist::{REQUEST_FAILED, write_file_atomic};
use super::super::service::read_state_json;
use super::super::{is_symlink_or_reparse, json_i64_opt, utf16_len};
use super::{INVALID_REQUEST, build_agents_overview};

const MAX_MODEL_ID_CHARS: usize = 256;
const MAX_INPUT_MODELS: usize = 1024;
const AGENT_OPTIONS_FILE: &str = "agent-options.json";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn validate_pinned_models(raw_models: &Value) -> Result<Vec<String>, &'static str> {
    let arr = raw_models.as_array().ok_or(INVALID_REQUEST)?;
    if arr.len() > MAX_INPUT_MODELS {
        return Err(INVALID_REQUEST);
    }
    let mut unique = Vec::with_capacity(arr.len().min(MAX_PINNED_MODELS + 1));
    for item in arr {
        let s = item.as_str().ok_or(INVALID_REQUEST)?;
        if s.is_empty()
            || utf16_len(s) > MAX_MODEL_ID_CHARS
            || s.trim() != s
            || s.chars().any(char::is_control)
        {
            return Err(INVALID_REQUEST);
        }
        if !unique.iter().any(|existing: &String| existing == s) {
            unique.push(s.to_owned());
        }
    }
    if unique.len() > MAX_PINNED_MODELS {
        return Err("conflict");
    }
    Ok(unique)
}

fn check_profile_dir(profile: &Path) -> Result<(), &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err(INVALID_REQUEST);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(REQUEST_FAILED),
    }
}

pub(super) fn handle_set_pinned_models(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
    agent_id: &str,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    if data.len() != 3 {
        return Err(INVALID_REQUEST);
    }
    let raw_models = data.get("models").ok_or(INVALID_REQUEST)?;
    let unique = validate_pinned_models(raw_models)?;

    check_profile_dir(profile)?;
    let loaded = read_state_json(profile, AGENT_OPTIONS_FILE)?;

    let mut doc = match loaded {
        None => {
            if unique.is_empty() {
                let overview = build_agents_overview(profile, raw, snapshot)?;
                return Ok((overview, None));
            }
            let mut root = Map::new();
            root.insert("version".into(), Value::from(1));
            root.insert("agents".into(), Value::Object(Map::new()));
            root
        }
        Some(val) => {
            let root = val.as_object().ok_or(REQUEST_FAILED)?.clone();
            if json_i64_opt(root.get("version")) != Some(1) {
                return Err(REQUEST_FAILED);
            }
            if let Some(agents) = root.get("agents")
                && !agents.is_object()
            {
                return Err(REQUEST_FAILED);
            }
            root
        }
    };

    let agents_map = doc
        .entry("agents".to_owned())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(REQUEST_FAILED)?;

    let changed = match agents_map.get_mut(agent_id) {
        None => {
            if unique.is_empty() {
                false
            } else {
                agents_map.insert(
                    agent_id.to_owned(),
                    json!({
                        "agentId": agent_id,
                        "config": [],
                        "remembered": {},
                        "levels": {},
                        "pinned": unique,
                        "observedAt": now_ms(),
                        "provisional": true,
                    }),
                );
                true
            }
        }
        Some(entry_val) => {
            let entry = entry_val.as_object_mut().ok_or(REQUEST_FAILED)?;
            let same = match entry.get("pinned") {
                None => unique.is_empty(),
                Some(Value::Array(arr)) => {
                    !unique.is_empty()
                        && arr.len() == unique.len()
                        && arr
                            .iter()
                            .zip(unique.iter())
                            .all(|(cur, want)| cur.as_str() == Some(want.as_str()))
                }
                Some(_) => false,
            };

            if same {
                false
            } else {
                if unique.is_empty() {
                    entry.remove("pinned");
                } else {
                    entry.insert(
                        "pinned".into(),
                        Value::Array(unique.into_iter().map(Value::String).collect()),
                    );
                }
                true
            }
        }
    };

    if changed {
        let mut text = serde_json::to_string(&Value::Object(doc)).map_err(|_| REQUEST_FAILED)?;
        text.push('\n');
        let target = profile.join("state").join(AGENT_OPTIONS_FILE);
        write_file_atomic(&target, text.as_bytes())?;
    }

    let overview = build_agents_overview(profile, raw, snapshot)?;
    Ok((overview, None))
}
