//! Loader, sanitizer, and atomic writer for `<profile>/state/bot-groups.json`.
//!
//! Mirrors `@shared/bot-groups::parseBotGroups`,
//! `@shared/project-groups::parseProjectGroups`, and `src/agent-host/bots/bot-groups.ts`.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Map, Value, json};

use super::storage::{MAX_SMALL_JSON_BYTES, ensure_safe_state_dir, read_safe_json};
use crate::desktop::account::store::{check_store_file, write_file_atomic};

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

impl BotGroup {
    pub(crate) fn to_wire_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("id".into(), json!(self.id));
        obj.insert("name".into(), json!(self.name));
        obj.insert("order".into(), json!(self.order));
        if let Some(pinned_at) = self.pinned_at {
            obj.insert("pinnedAt".into(), json!(pinned_at));
        }
        Value::Object(obj)
    }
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
        let groups: Vec<Value> = self.groups.iter().map(BotGroup::to_wire_json).collect();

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

    pub(crate) fn create_group(
        &mut self,
        raw_name: &str,
        bot_ids: &[String],
        existing_bots: &HashSet<String>,
    ) -> Result<BotGroup, &'static str> {
        let name = valid_group_name(raw_name).ok_or("invalid_request")?;
        if self.groups.len() >= MAX_BOT_GROUPS {
            return Err("invalid_request");
        }
        let id = new_group_id()?;
        let group = BotGroup {
            id: id.clone(),
            name,
            order: self.groups.len(),
            pinned_at: None,
        };
        self.groups.push(group.clone());
        for bot_id in bot_ids {
            if existing_bots.contains(bot_id) {
                self.members.insert(bot_id.clone(), id.clone());
            }
        }
        Ok(group)
    }

    pub(crate) fn rename_group(
        &mut self,
        id: &str,
        raw_name: &str,
    ) -> Result<BotGroup, &'static str> {
        if !is_valid_group_id(id) {
            return Err("invalid_request");
        }
        let name = valid_group_name(raw_name).ok_or("invalid_request")?;
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("not_found")?;
        group.name = name;
        Ok(group.clone())
    }

    pub(crate) fn delete_group(&mut self, id: &str) -> Result<(), &'static str> {
        if !is_valid_group_id(id) {
            return Err("invalid_request");
        }
        let before = self.groups.len();
        self.groups.retain(|g| g.id != id);
        if self.groups.len() == before {
            return Err("not_found");
        }
        for (idx, g) in self.groups.iter_mut().enumerate() {
            g.order = idx;
        }
        self.members.retain(|_, gid| gid != id);
        Ok(())
    }

    pub(crate) fn reorder_groups(&mut self, ids: &[String]) -> Result<(), &'static str> {
        for id in ids {
            if !is_valid_group_id(id) {
                return Err("invalid_request");
            }
        }
        let mut by_id: BTreeMap<String, BotGroup> =
            self.groups.drain(..).map(|g| (g.id.clone(), g)).collect();
        let mut reordered = Vec::with_capacity(by_id.len());
        let mut seen = HashSet::new();
        for id in ids {
            if seen.insert(id.as_str())
                && let Some(group) = by_id.remove(id)
            {
                reordered.push(group);
            }
        }
        let mut rest: Vec<BotGroup> = by_id.into_values().collect();
        rest.sort_by_key(|g| g.order);
        reordered.extend(rest);
        for (idx, group) in reordered.iter_mut().enumerate() {
            group.order = idx;
        }
        self.groups = reordered;
        Ok(())
    }

    pub(crate) fn set_group(
        &mut self,
        bot_id: &str,
        group_id: Option<&str>,
    ) -> Result<(), &'static str> {
        if let Some(gid) = group_id {
            if !is_valid_group_id(gid) {
                return Err("invalid_request");
            }
            if !self.groups.iter().any(|g| g.id == gid) {
                return Err("not_found");
            }
            self.members.insert(bot_id.to_owned(), gid.to_owned());
        } else {
            self.members.remove(bot_id);
        }
        Ok(())
    }

    pub(crate) fn pin_bot(&mut self, bot_id: &str, pinned: bool, now_ms: i64) {
        if !pinned {
            self.pins.remove(bot_id);
            return;
        }
        let at = now_ms.max(0) as u64;
        self.pins.entry(bot_id.to_owned()).or_insert(BotPin {
            pinned_at: at,
            pin_scope: None,
        });
    }

    pub(crate) fn pin_group(
        &mut self,
        id: &str,
        pinned: bool,
        now_ms: i64,
    ) -> Result<BotGroup, &'static str> {
        if !is_valid_group_id(id) {
            return Err("invalid_request");
        }
        let group = self
            .groups
            .iter_mut()
            .find(|g| g.id == id)
            .ok_or("not_found")?;
        if pinned {
            if group.pinned_at.is_none() {
                group.pinned_at = Some(now_ms.max(0) as u64);
            }
        } else {
            group.pinned_at = None;
        }
        Ok(group.clone())
    }
}

fn new_group_id() -> Result<String, &'static str> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| "request_failed")?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let mut out = String::with_capacity(36);
    let _ = write!(
        &mut out,
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    );
    Ok(out)
}

pub(crate) fn load_bot_groups(profile: &Path) -> Result<BotGroupsState, &'static str> {
    let Some(val) = read_safe_json(profile, &["state", "bot-groups.json"], MAX_SMALL_JSON_BYTES)?
    else {
        return Ok(BotGroupsState::default());
    };
    let Some(obj) = val.as_object() else {
        return Err("request_failed");
    };
    if let Some(version) = obj.get("version") {
        if version.as_i64() != Some(1) {
            return Err("unsupported_version");
        }
    }
    Ok(parse_bot_groups(&val))
}

pub(crate) fn save_bot_groups(profile: &Path, state: &BotGroupsState) -> Result<(), &'static str> {
    let state_dir = ensure_safe_state_dir(profile)?;
    let file = state_dir.join("bot-groups.json");
    check_store_file(&file)?;
    let mut obj = match state.to_wire_json() {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    obj.insert("version".into(), json!(1));
    let mut text =
        serde_json::to_string_pretty(&Value::Object(obj)).map_err(|_| "request_failed")?;
    text.push('\n');
    write_file_atomic(&file, text.as_bytes())
}

pub(crate) fn is_valid_group_id(value: &str) -> bool {
    let utf16_len = value.encode_utf16().count();
    utf16_len > 0
        && utf16_len <= MAX_BOT_GROUP_ID_CHARS
        && !value.contains('\0')
        && !value.chars().any(char::is_whitespace)
}

pub(crate) fn valid_group_name(raw: &str) -> Option<String> {
    if raw.contains('\0') || raw.chars().any(char::is_control) {
        return None;
    }
    let trimmed = raw.trim();
    let utf16_len = trimmed.encode_utf16().count();
    if utf16_len == 0 || utf16_len > MAX_BOT_GROUP_NAME_CHARS {
        return None;
    }
    Some(trimmed.to_owned())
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
