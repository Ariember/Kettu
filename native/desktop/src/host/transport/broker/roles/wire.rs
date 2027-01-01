//! Wire request parsing, validation, normalization, and path-free role projection
//! matching `native/desktop/preview/live-roles.ts`.

use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub(super) const ROLE_FILE_BYTES: usize = 32 * 1024;
pub(super) const ROLE_SLUG_MAX_CHARS: usize = 64;
pub(super) const ROLE_TITLE_CHARS: usize = 100;
pub(super) const ROLE_DESCRIPTION_CHARS: usize = 500;
pub(super) const ROLE_SUGGESTION_CHARS: usize = 200;
pub(super) const ROLE_NEEDS_LIMIT: usize = 20;
pub(super) const ROLE_NEED_ITEM_CHARS: usize = 200;

const LIST_KEYS: &[&str] = &["action"];
const SHOW_KEYS: &[&str] = &["action", "slug"];
const SAVE_KEYS: &[&str] = &[
    "action",
    "mode",
    "slug",
    "previousSlug",
    "title",
    "description",
    "suggests",
    "needs",
    "body",
];
const DELETE_KEYS: &[&str] = &["action", "slug", "confirmed"];
const SUGGESTS_KEYS: &[&str] = &["agent", "model", "effort"];
const NEEDS_KEYS: &[&str] = &["skills", "mcp"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RoleSuggests {
    pub(super) agent: Option<String>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
}

impl RoleSuggests {
    pub(super) fn to_json(&self) -> Value {
        let mut out = Map::new();
        if let Some(agent) = &self.agent
            && !agent.is_empty()
        {
            out.insert("agent".into(), Value::String(agent.clone()));
        }
        if let Some(model) = &self.model
            && !model.is_empty()
        {
            out.insert("model".into(), Value::String(model.clone()));
        }
        if let Some(effort) = &self.effort
            && !effort.is_empty()
        {
            out.insert("effort".into(), Value::String(effort.clone()));
        }
        Value::Object(out)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RoleNeeds {
    pub(super) skills: Vec<String>,
    pub(super) mcp: Vec<String>,
}

impl RoleNeeds {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "skills": self.skills,
            "mcp": self.mcp,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WireRole {
    pub(super) ref_name: String,
    pub(super) slug: String,
    pub(super) title: String,
    pub(super) description: String,
    pub(super) suggests: RoleSuggests,
    pub(super) needs: RoleNeeds,
    pub(super) body: String,
}

impl WireRole {
    /// Projects a path-free role payload matching `WireRole` in `live-roles.ts`.
    /// Intentionally omits `file` and `rolesDir` so host filesystem paths never cross to the UI.
    pub(super) fn to_json(&self) -> Value {
        json!({
            "ref": self.ref_name,
            "slug": self.slug,
            "title": self.title,
            "description": self.description,
            "suggests": self.suggests.to_json(),
            "needs": self.needs.to_json(),
            "body": self.body,
            "origin": { "kind": "user" },
            "editable": true,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SaveMode {
    Create,
    Edit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SaveRequest {
    pub(super) mode: SaveMode,
    pub(super) slug: String,
    pub(super) previous_slug: Option<String>,
    pub(super) title: String,
    pub(super) description: Option<String>,
    pub(super) suggests: Option<RoleSuggests>,
    pub(super) needs: Option<RoleNeeds>,
    pub(super) body: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Request {
    List,
    Show { slug: Option<String> },
    Save(SaveRequest),
    Delete { slug: String },
}

pub(super) fn has_forbidden_control(value: &str, allow_newline: bool) -> bool {
    for ch in value.chars() {
        let code = ch as u32;
        if code == 0x7f {
            return true;
        }
        if code < 0x20 {
            if allow_newline && matches!(code, 0x09 | 0x0a | 0x0d) {
                continue;
            }
            return true;
        }
    }
    false
}

pub(super) fn normalize_single_line(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn slice_chars(value: &str, max_chars: usize) -> String {
    value.chars().take(max_chars).collect()
}

pub(super) fn normalize_newlines(value: &str) -> String {
    if value.contains('\r') {
        value.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        value.to_owned()
    }
}

/// Matches `ROLE_ITEM_NAME = /^[A-Za-z0-9](?:[A-Za-z0-9._-]{0,62}[A-Za-z0-9])?$/`
/// with the additional `!slug.contains("..")` guard.
pub(super) fn is_valid_role_slug(slug: &str) -> bool {
    let bytes = slug.as_bytes();
    if bytes.is_empty() || bytes.len() > ROLE_SLUG_MAX_CHARS || slug.contains("..") {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(*b, b'.' | b'_' | b'-'))
}

fn assert_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("unexpected_field");
    }
    Ok(())
}

fn parse_slug(value: Option<&Value>) -> Result<String, &'static str> {
    let raw = value.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = raw.trim();
    if !is_valid_role_slug(trimmed) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_required_title(value: Option<&Value>) -> Result<String, &'static str> {
    let raw = value.and_then(Value::as_str).ok_or("missing_text")?;
    if has_forbidden_control(raw, false) {
        return Err("invalid_request");
    }
    let clean = normalize_single_line(raw);
    if clean.is_empty() {
        return Err("empty_text");
    }
    if clean.chars().count() > ROLE_TITLE_CHARS {
        return Err("text_too_long");
    }
    Ok(clean)
}

fn parse_optional_description(value: Option<&Value>) -> Result<Option<String>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let raw = val.as_str().ok_or("invalid_request")?;
    if has_forbidden_control(raw, false) {
        return Err("invalid_request");
    }
    let clean = normalize_single_line(raw);
    if clean.chars().count() > ROLE_DESCRIPTION_CHARS {
        return Err("text_too_long");
    }
    Ok(Some(clean))
}

fn parse_optional_suggests(value: Option<&Value>) -> Result<Option<RoleSuggests>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or("invalid_request")?;
    assert_allowed_keys(obj, SUGGESTS_KEYS)?;
    let mut out = RoleSuggests::default();
    for key in ["agent", "model", "effort"] {
        let Some(raw_val) = obj.get(key) else {
            continue;
        };
        if raw_val.is_null() {
            continue;
        }
        let raw = raw_val.as_str().ok_or("invalid_request")?;
        if has_forbidden_control(raw, false) {
            return Err("invalid_request");
        }
        let clean = normalize_single_line(raw);
        if clean.chars().count() > ROLE_SUGGESTION_CHARS {
            return Err("text_too_long");
        }
        if !clean.is_empty() {
            match key {
                "agent" => out.agent = Some(clean),
                "model" => out.model = Some(clean),
                "effort" => out.effort = Some(clean),
                _ => {}
            }
        }
    }
    Ok(Some(out))
}

fn parse_need_array(value: Option<&Value>) -> Result<Vec<String>, &'static str> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let items = val.as_array().ok_or("invalid_request")?;
    if items.len() > ROLE_NEEDS_LIMIT {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        let raw = item.as_str().ok_or("invalid_request")?;
        if has_forbidden_control(raw, false) {
            return Err("invalid_request");
        }
        let clean = normalize_single_line(raw);
        if clean.is_empty() {
            return Err("invalid_request");
        }
        if clean.chars().count() > ROLE_NEED_ITEM_CHARS {
            return Err("text_too_long");
        }
        if seen.insert(clean.clone()) {
            out.push(clean);
        }
    }
    Ok(out)
}

fn parse_optional_needs(value: Option<&Value>) -> Result<Option<RoleNeeds>, &'static str> {
    let Some(val) = value else {
        return Ok(None);
    };
    let obj = val.as_object().ok_or("invalid_request")?;
    assert_allowed_keys(obj, NEEDS_KEYS)?;
    Ok(Some(RoleNeeds {
        skills: parse_need_array(obj.get("skills"))?,
        mcp: parse_need_array(obj.get("mcp"))?,
    }))
}

fn parse_body(value: Option<&Value>) -> Result<String, &'static str> {
    let raw = value.and_then(Value::as_str).ok_or("missing_text")?;
    if has_forbidden_control(raw, true) {
        return Err("invalid_request");
    }
    let normalized = normalize_newlines(raw);
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return Err("empty_text");
    }
    if trimmed.len() > ROLE_FILE_BYTES {
        return Err("text_too_long");
    }
    Ok(trimmed.to_owned())
}

pub(super) fn parse_request(data: &Value) -> Result<Request, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "show" => {
            assert_allowed_keys(obj, SHOW_KEYS)?;
            let slug = match obj.get("slug") {
                None => None,
                Some(val) => Some(parse_slug(Some(val))?),
            };
            Ok(Request::Show { slug })
        }
        "list" => {
            assert_allowed_keys(obj, LIST_KEYS)?;
            Ok(Request::List)
        }
        "save" => {
            assert_allowed_keys(obj, SAVE_KEYS)?;
            let mode = match obj.get("mode").and_then(Value::as_str) {
                Some("create") => SaveMode::Create,
                Some("edit") => SaveMode::Edit,
                _ => return Err("invalid_request"),
            };
            let slug = parse_slug(obj.get("slug"))?;
            let previous_slug = match mode {
                SaveMode::Edit => Some(parse_slug(obj.get("previousSlug"))?),
                SaveMode::Create => {
                    if obj.contains_key("previousSlug") {
                        return Err("invalid_request");
                    }
                    None
                }
            };
            let title = parse_required_title(obj.get("title"))?;
            let description = parse_optional_description(obj.get("description"))?;
            let suggests = parse_optional_suggests(obj.get("suggests"))?;
            let needs = parse_optional_needs(obj.get("needs"))?;
            let body = parse_body(obj.get("body"))?;
            Ok(Request::Save(SaveRequest {
                mode,
                slug,
                previous_slug,
                title,
                description,
                suggests,
                needs,
                body,
            }))
        }
        "delete" => {
            assert_allowed_keys(obj, DELETE_KEYS)?;
            if obj.get("confirmed") != Some(&Value::Bool(true)) {
                return Err("operation_restricted");
            }
            let slug = parse_slug(obj.get("slug"))?;
            Ok(Request::Delete { slug })
        }
        _ => Err("invalid_request"),
    }
}
