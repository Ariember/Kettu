//! Read-only loader and sanitizer for `<profile>/state/bot-groups.json`.
//!
//! Mirrors `@shared/bot-groups::parseBotGroups` and
//! `@shared/project-groups::parseProjectGroups` without mutating disk state.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::NEEDS_HOST;
use super::storage::{MAX_SMALL_JSON_BYTES, read_safe_json};

const MAX_BOT_GROUPS: usize = 100;
const MAX_BOT_GROUP_NAME_CHARS: usize = 100;
const MAX_BOT_GROUP_ID_CHARS: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BotGroup {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) order: usize,
    pub(crate) pinned_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct BotPin {
    pub(crate) pinned_at: u64,
    pub(crate) pin_scope: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct BotGroupsState {
    pub(crate) groups: Vec<BotGroup>,
    pub(crate) members: BTreeMap<String, String>,
    pub(crate) pins: BTreeMap<String, BotPin>,
}

impl BotGroupsState {
    pub(crate) fn to_wire_json(&self) -> Value {
        let groups: Vec<Value> = self
            .groups
            .iter()
            .map(|g| {
                let mut obj = Map::new();
                obj.insert("id".into(), json!(g.id));
                obj.insert("name".into(), json!(g.name));
                obj.insert("order".into(), json!(g.order));
                if let Some(pinned_at) = g.pinned_at {
                    obj.insert("pinnedAt".into(), json!(pinned_at));
                }
                Value::Object(obj)
            })
            .collect();

        let mut members = Map::new();
        for (bot_id, group_id) in &self.members {
            members.insert(bot_id.clone(), json!(group_id));
        }

        let mut root = Map::new();
        root.insert("groups".into(), Value::Array(groups));
        root.insert("members".into(), Value::Object(members));

        if !self.pins.is_empty() {
            let mut pins = Map::new();
            for (bot_id, pin) in &self.pins {
                let mut entry = Map::new();
                entry.insert("pinnedAt".into(), json!(pin.pinned_at));
                if let Some(scope) = pin.pin_scope {
                    entry.insert("pinScope".into(), json!(scope));
                }
                pins.insert(bot_id.clone(), Value::Object(entry));
            }
            root.insert("pins".into(), Value::Object(pins));
        }

        Value::Object(root)
    }
}

pub(crate) fn load_bot_groups(profile: &Path) -> Result<BotGroupsState, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "bot-groups.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(BotGroupsState::default());
    };
    let Some(obj) = val.as_object() else {
        return Err(NEEDS_HOST);
    };
    if let Some(version) = obj.get("version") {
        if version.as_i64() != Some(1) {
            return Err(NEEDS_HOST);
        }
    }
    Ok(parse_bot_groups(&val))
}

pub(crate) fn parse_bot_groups(raw: &Value) -> BotGroupsState {
    let Some(obj) = raw.as_object() else {
        return BotGroupsState::default();
    };

    let groups = parse_project_groups(obj.get("groups"));
    let valid_ids: HashSet<&str> = groups.iter().map(|g| g.id.as_str()).collect();

    let mut members = BTreeMap::new();
    if let Some(raw_members) = obj.get("members").and_then(Value::as_object) {
        for (bot_id, group_val) in raw_members {
            if bot_id.is_empty() {
                continue;
            }
            let Some(group_id) = group_val.as_str() else {
                continue;
            };
            if is_valid_group_id(group_id) && valid_ids.contains(group_id) {
                members.insert(bot_id.clone(), group_id.to_owned());
            }
        }
    }

    let mut pins = BTreeMap::new();
    if let Some(raw_pins) = obj.get("pins").and_then(Value::as_object) {
        for (bot_id, pin_val) in raw_pins {
            if bot_id.is_empty() {
                continue;
            }
            let Some(pin_obj) = pin_val.as_object() else {
                continue;
            };
            let Some(pinned_at) = finite_non_neg_u64(pin_obj.get("pinnedAt")) else {
                continue;
            };
            let pin_scope = match pin_obj.get("pinScope").and_then(Value::as_str) {
                Some("sidebar") => Some("sidebar"),
                _ => None,
            };
            pins.insert(
                bot_id.clone(),
                BotPin {
                    pinned_at,
                    pin_scope,
                },
            );
        }
    }

    BotGroupsState {
        groups,
        members,
        pins,
    }
}

fn parse_project_groups(raw: Option<&Value>) -> Vec<BotGroup> {
    let Some(arr) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut parsed: Vec<(u64, usize, String, String, Option<u64>)> = Vec::new();

    for (index, entry) in arr.iter().enumerate() {
        let Some(rec) = entry.as_object() else {
            continue;
        };
        let Some(id) = rec.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !is_valid_group_id(id) || seen.contains(id) {
            continue;
        }
        let Some(name) = rec
            .get("name")
            .and_then(Value::as_str)
            .and_then(valid_group_name)
        else {
            continue;
        };
        let order = safe_non_neg_order(rec.get("order")).unwrap_or(u64::MAX);
        let pinned_at = finite_non_neg_u64(rec.get("pinnedAt"));

        seen.insert(id.to_owned());
        parsed.push((order, index, id.to_owned(), name, pinned_at));
        if parsed.len() >= MAX_BOT_GROUPS {
            break;
        }
    }

    parsed.sort_by_key(|(order, index, _, _, _)| (*order, *index));
    parsed
        .into_iter()
        .enumerate()
        .map(|(order, (_, _, id, name, pinned_at))| BotGroup {
            id,
            name,
            order,
            pinned_at,
        })
        .collect()
}

fn is_valid_group_id(value: &str) -> bool {
    let utf16_len = value.encode_utf16().count();
    utf16_len > 0
        && utf16_len <= MAX_BOT_GROUP_ID_CHARS
        && !value.contains('\0')
        && !value.chars().any(char::is_whitespace)
}

fn valid_group_name(raw: &str) -> Option<String> {
    if raw.contains('\0') {
        return None;
    }
    let trimmed = raw.trim();
    let utf16_len = trimmed.encode_utf16().count();
    if utf16_len == 0 || utf16_len > MAX_BOT_GROUP_NAME_CHARS {
        return None;
    }
    Some(trimmed.to_owned())
}

fn safe_non_neg_order(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    if let Some(u) = v.as_u64() {
        return (u <= 9_007_199_254_740_991).then_some(u);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= 9_007_199_254_740_991.0 {
        Some(f as u64)
    } else {
        None
    }
}

fn finite_non_neg_u64(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    if let Some(u) = v.as_u64() {
        return Some(u);
    }
    let f = v.as_f64()?;
    if f.is_finite() && f >= 0.0 && f <= (u64::MAX as f64) {
        Some(f.trunc() as u64)
    } else {
        None
    }
}
