//! Role Markdown + YAML front matter parsing and canonical serialization
//! matching `src/agent-host/roles/format.ts` and `src/shared/role-editor-draft.ts`.

use serde_json::{Map, Value};
use std::collections::HashSet;

use super::wire::{
    ROLE_DESCRIPTION_CHARS, ROLE_FILE_BYTES, ROLE_NEED_ITEM_CHARS, ROLE_NEEDS_LIMIT,
    ROLE_SUGGESTION_CHARS, ROLE_TITLE_CHARS, RoleNeeds, RoleSuggests, WireRole, is_valid_role_slug,
    normalize_newlines, normalize_single_line, slice_chars,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RoleDefinition {
    pub(super) title: Option<String>,
    pub(super) description: String,
    pub(super) suggests: RoleSuggests,
    pub(super) needs: RoleNeeds,
    pub(super) body: String,
}

/// Splits YAML front matter matching `FRONT_MATTER` in `src/agent-host/commands/format.ts`:
/// `/^\uFEFF?---[ \t]*\r?\n([\s\S]*?)\r?\n(?:---|\.\.\.)[ \t]*(?:\r?\n|$)/`.
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(after_open) = stripped.strip_prefix("---") else {
        return (None, stripped);
    };
    let Some(open_end) = after_open.find('\n') else {
        return (None, stripped);
    };
    let open_trail = after_open[..open_end]
        .strip_suffix('\r')
        .unwrap_or(&after_open[..open_end]);
    if !open_trail.bytes().all(|b| b == b' ' || b == b'\t') {
        return (None, stripped);
    }

    let rest = &after_open[open_end + 1..];
    let mut offset = 0usize;
    while let Some(nl_rel) = rest[offset..].find('\n') {
        let nl = offset + nl_rel;
        let line_start = nl + 1;
        let next_nl = rest[line_start..]
            .find('\n')
            .map(|p| line_start + p)
            .unwrap_or(rest.len());
        let candidate = rest[line_start..next_nl]
            .strip_suffix('\r')
            .unwrap_or(&rest[line_start..next_nl]);
        if let Some(trail) = candidate
            .strip_prefix("---")
            .or_else(|| candidate.strip_prefix("..."))
            && trail.bytes().all(|b| b == b' ' || b == b'\t')
        {
            let yaml_end = if nl > 0 && rest.as_bytes()[nl - 1] == b'\r' {
                nl - 1
            } else {
                nl
            };
            let body_start = if next_nl < rest.len() {
                next_nl + 1
            } else {
                rest.len()
            };
            return (Some(&rest[..yaml_end]), &rest[body_start..]);
        }
        offset = line_start;
    }
    (None, stripped)
}

fn parse_frontmatter_map(yaml: &str) -> Option<Map<String, Value>> {
    if yaml.lines().all(|line| {
        let trimmed = line.trim();
        trimmed.is_empty() || trimmed.starts_with('#')
    }) {
        return Some(Map::new());
    }
    match serde_saphyr::from_str::<Value>(yaml).ok()? {
        Value::Null => Some(Map::new()),
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn parse_frontmatter_suggestion(
    data: &Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ()> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            let clean = slice_chars(&normalize_single_line(raw), ROLE_SUGGESTION_CHARS);
            Ok((!clean.is_empty()).then_some(clean))
        }
        Some(_) => Err(()),
    }
}

fn parse_frontmatter_names(data: &Map<String, Value>, key: &str) -> Result<Vec<String>, ()> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            if items.len() > ROLE_NEEDS_LIMIT {
                return Err(());
            }
            let mut out = Vec::with_capacity(items.len());
            let mut seen = HashSet::with_capacity(items.len());
            for item in items {
                let raw = item.as_str().ok_or(())?;
                let trimmed = raw.trim();
                if trimmed.is_empty() || raw.chars().count() > ROLE_NEED_ITEM_CHARS {
                    return Err(());
                }
                if seen.insert(trimmed.to_owned()) {
                    out.push(trimmed.to_owned());
                }
            }
            Ok(out)
        }
        Some(_) => Err(()),
    }
}

/// Parses a role Markdown file; returns `None` when front matter is invalid or instructions are empty.
pub(super) fn parse_role(text: &str) -> Option<RoleDefinition> {
    let (front_yaml, raw_body) = split_frontmatter(text);
    let data = match front_yaml {
        Some(yaml) => parse_frontmatter_map(yaml)?,
        None => Map::new(),
    };

    let title = match data.get("name") {
        None => None,
        Some(Value::String(raw)) => {
            let clean = slice_chars(&normalize_single_line(raw), ROLE_TITLE_CHARS);
            (!clean.is_empty()).then_some(clean)
        }
        Some(_) => return None,
    };

    let description = match data.get("description") {
        None => String::new(),
        Some(Value::String(raw)) => {
            slice_chars(&normalize_single_line(raw), ROLE_DESCRIPTION_CHARS)
        }
        Some(_) => return None,
    };

    let suggests = RoleSuggests {
        agent: parse_frontmatter_suggestion(&data, "agent").ok()?,
        model: parse_frontmatter_suggestion(&data, "model").ok()?,
        effort: parse_frontmatter_suggestion(&data, "effort").ok()?,
    };

    let needs = RoleNeeds {
        skills: parse_frontmatter_names(&data, "skills").ok()?,
        mcp: parse_frontmatter_names(&data, "mcp").ok()?,
    };

    let normalized_body = normalize_newlines(raw_body);
    let body = normalized_body.trim();
    if body.is_empty() || body.len() > ROLE_FILE_BYTES {
        return None;
    }

    Some(RoleDefinition {
        title,
        description,
        suggests,
        needs,
        body: body.to_owned(),
    })
}

fn needs_yaml_quotes(value: &str) -> bool {
    if value.is_empty() || value == "---" || value == "..." {
        return true;
    }
    let bytes = value.as_bytes();
    if matches!(bytes[0], b' ' | b'\t') || matches!(bytes[bytes.len() - 1], b' ' | b'\t') {
        return true;
    }
    if matches!(
        bytes[0],
        b'-' | b'?'
            | b':'
            | b','
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'#'
            | b'&'
            | b'*'
            | b'!'
            | b'|'
            | b'>'
            | b'\''
            | b'"'
            | b'%'
            | b'@'
            | b'`'
    ) {
        return true;
    }
    if value.ends_with(':')
        || value.contains(": ")
        || value.contains(":\t")
        || value.contains(" #")
        || value.contains("\t#")
        || value.contains(['\n', '\r', '\t', '\u{0085}', '\u{2028}', '\u{2029}'])
        || value.chars().any(char::is_control)
    {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "true"
            | "false"
            | "null"
            | "~"
            | "yes"
            | "no"
            | "on"
            | "off"
            | "y"
            | "n"
            | ".nan"
            | ".inf"
            | "+.inf"
            | "-.inf"
    ) {
        return true;
    }
    if lower.starts_with("0x") || lower.starts_with("0o") || lower.starts_with("0b") {
        return true;
    }
    value.parse::<f64>().is_ok()
}

fn yaml_scalar(value: &str) -> String {
    if needs_yaml_quotes(value) {
        serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
    } else {
        value.to_owned()
    }
}

fn clean_need_list(items: &[String]) -> Result<Vec<String>, &'static str> {
    if items.len() > ROLE_NEEDS_LIMIT {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(items.len());
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim();
        if trimmed.is_empty() || item.chars().count() > ROLE_NEED_ITEM_CHARS {
            return Err("invalid_request");
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

/// Serializes a role definition into canonical Markdown + YAML front matter matching
/// `formatRoleMarkdown` in `src/shared/role-editor-draft.ts`.
pub(super) fn serialize_role(role: &RoleDefinition) -> Result<String, &'static str> {
    let normalized_body = normalize_newlines(&role.body);
    let body = normalized_body.trim();
    if body.is_empty() {
        return Err("empty_text");
    }

    let mut lines = Vec::new();
    if let Some(raw_title) = &role.title {
        let title = slice_chars(&normalize_single_line(raw_title), ROLE_TITLE_CHARS);
        if !title.is_empty() {
            lines.push(format!("name: {}", yaml_scalar(&title)));
        }
    }
    let description = slice_chars(
        &normalize_single_line(&role.description),
        ROLE_DESCRIPTION_CHARS,
    );
    if !description.is_empty() {
        lines.push(format!("description: {}", yaml_scalar(&description)));
    }
    for (key, raw) in [
        ("agent", role.suggests.agent.as_deref()),
        ("model", role.suggests.model.as_deref()),
        ("effort", role.suggests.effort.as_deref()),
    ] {
        if let Some(raw_val) = raw {
            let clean = slice_chars(&normalize_single_line(raw_val), ROLE_SUGGESTION_CHARS);
            if !clean.is_empty() {
                lines.push(format!("{key}: {}", yaml_scalar(&clean)));
            }
        }
    }

    let skills = clean_need_list(&role.needs.skills)?;
    let mcp = clean_need_list(&role.needs.mcp)?;
    if !skills.is_empty() {
        lines.push("skills:".to_owned());
        for skill in &skills {
            lines.push(format!("  - {}", yaml_scalar(skill)));
        }
    }
    if !mcp.is_empty() {
        lines.push("mcp:".to_owned());
        for server in &mcp {
            lines.push(format!("  - {}", yaml_scalar(server)));
        }
    }

    if lines.is_empty() {
        return if body.starts_with("---") {
            Ok(format!("---\n{{}}\n---\n\n{body}\n"))
        } else {
            Ok(format!("{body}\n"))
        };
    }

    Ok(format!("---\n{}\n---\n\n{body}\n", lines.join("\n")))
}

fn project_need_list(items: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(items.len().min(ROLE_NEEDS_LIMIT));
    let mut seen = HashSet::with_capacity(items.len().min(ROLE_NEEDS_LIMIT));
    for item in items {
        let clean = slice_chars(&normalize_single_line(item), ROLE_NEED_ITEM_CHARS);
        if !clean.is_empty() && seen.insert(clean.clone()) {
            out.push(clean);
            if out.len() >= ROLE_NEEDS_LIMIT {
                break;
            }
        }
    }
    out
}

pub(super) fn project_role(slug: &str, def: RoleDefinition) -> Result<WireRole, &'static str> {
    let slug = slug.trim();
    if !is_valid_role_slug(slug) {
        return Err("request_failed");
    }
    let title = def
        .title
        .map(|t| slice_chars(&normalize_single_line(&t), ROLE_TITLE_CHARS))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| slug.to_owned());
    let description = slice_chars(
        &normalize_single_line(&def.description),
        ROLE_DESCRIPTION_CHARS,
    );
    let project_sugg = |raw: Option<String>| {
        raw.map(|v| slice_chars(&normalize_single_line(&v), ROLE_SUGGESTION_CHARS))
            .filter(|v| !v.is_empty())
    };
    let suggests = RoleSuggests {
        agent: project_sugg(def.suggests.agent),
        model: project_sugg(def.suggests.model),
        effort: project_sugg(def.suggests.effort),
    };
    let needs = RoleNeeds {
        skills: project_need_list(&def.needs.skills),
        mcp: project_need_list(&def.needs.mcp),
    };
    let body = normalize_newlines(&def.body);
    if body.len() > ROLE_FILE_BYTES {
        return Err("request_failed");
    }
    Ok(WireRole {
        ref_name: slug.to_owned(),
        slug: slug.to_owned(),
        title,
        description,
        suggests,
        needs,
        body,
    })
}
