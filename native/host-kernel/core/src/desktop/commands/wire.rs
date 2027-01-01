//! Wire validation, sanitization, command merging, and safe filesystem helpers
//! matching `native/desktop/preview/live-commands.ts`.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use crate::desktop::agents::catalog::harness_of;

pub(crate) const MAX_COMMANDS: usize = 400;
pub(crate) const MAX_NAME_CHARS: usize = 80;
pub(crate) const MAX_DESC_CHARS: usize = 240;
pub(crate) const MAX_HINT_CHARS: usize = 120;
pub(crate) const MAX_SOURCE_LABEL_CHARS: usize = 64;

#[derive(Debug)]
pub(crate) struct ParsedRequest {
    pub(crate) commands_handle: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UserCommand {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) input_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlashCommand {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) input_hint: Option<String>,
    pub(crate) is_skill: bool,
}

/// Validates `{ "action": "list", "commandsHandle"?: string }` per `live-commands.ts`.
pub(crate) fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if action != "list" {
        return Err("unsupported_op");
    }
    for key in obj.keys() {
        if key != "action" && key != "commandsHandle" {
            return Err("unexpected_field");
        }
    }
    let commands_handle = match obj.get("commandsHandle") {
        None => None,
        Some(val) => {
            let s = val.as_str().ok_or("invalid_request")?;
            if !is_valid_commands_handle(s) {
                return Err("invalid_request");
            }
            Some(s.to_owned())
        }
    };
    Ok(ParsedRequest { commands_handle })
}

fn is_valid_commands_handle(value: &str) -> bool {
    let bytes = value.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
}

/// Matches `hasForbiddenControl` in `native/desktop/preview/live-commands.ts`.
pub(crate) fn has_forbidden_control(value: &str) -> bool {
    value.chars().any(|ch| {
        let code = ch as u32;
        code == 0x7f || (code < 0x20 && code != 0x09 && code != 0x0a && code != 0x0d)
    })
}

pub(crate) fn utf16_len(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

/// Collapses whitespace into single spaces and clips to `max_utf16` UTF-16 code units
/// with a trailing ellipsis, matching `normalizeSingleLine` in `live-commands.ts`.
pub(crate) fn normalize_single_line(value: &str, max_utf16: usize) -> String {
    let clean = collapse_whitespace(value);
    if utf16_len(&clean) <= max_utf16 {
        return clean;
    }
    let budget = max_utf16.saturating_sub(1);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in clean.chars() {
        let units = ch.len_utf16();
        if used + units > budget {
            break;
        }
        out.push(ch);
        used += units;
    }
    let trimmed = out.trim_end().to_owned();
    format!("{trimmed}\u{2026}")
}

/// Replaces runs of Unicode whitespace (including `\r`, `\n`, `\t`) with single ASCII spaces.
pub(crate) fn collapse_whitespace(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut in_ws = false;
    for ch in value.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            out.push(ch);
            in_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Matches `parseCommandName` in `native/desktop/preview/live-commands.ts`.
pub(crate) fn parse_command_name(value: &str) -> Option<String> {
    if has_forbidden_control(value) {
        return None;
    }
    let clean = collapse_whitespace(value);
    if clean.is_empty() || utf16_len(&clean) > MAX_NAME_CHARS || clean.contains('/') {
        return None;
    }
    Some(clean)
}

/// Matches `parseAgentCommands` in `native/desktop/preview/live-commands.ts`.
pub(crate) fn parse_agent_commands(items: &[Value]) -> Vec<SlashCommand> {
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .and_then(parse_command_name)
        else {
            continue;
        };
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| !has_forbidden_control(s))
            .map(|s| normalize_single_line(s, MAX_DESC_CHARS))
            .unwrap_or_default();
        let input_hint = obj
            .get("inputHint")
            .and_then(Value::as_str)
            .filter(|s| !has_forbidden_control(s))
            .map(|s| normalize_single_line(s, MAX_HINT_CHARS))
            .filter(|s| !s.is_empty());
        let is_skill = obj.get("kind").and_then(Value::as_str) == Some("skill");
        out.push(SlashCommand {
            name,
            description,
            input_hint,
            is_skill,
        });
        if out.len() >= MAX_COMMANDS {
            break;
        }
    }
    out
}

/// Matches `agentDisplayName` and `HARNESS_LABELS` in `live-commands.ts`.
pub(crate) fn agent_display_name(agent_id: &str) -> String {
    let harness = harness_of(agent_id);
    let base = match harness {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "cline" => "Cline",
        "pi" => "Pi",
        "deepseek" => "DeepSeek",
        "antigravity" => "Antigravity",
        "devin" => "Devin",
        other => other,
    };
    let Some((_, rest)) = agent_id.split_once('~') else {
        return base.to_owned();
    };
    let suffix = normalize_single_line(rest, 32);
    if suffix.is_empty() {
        base.to_owned()
    } else {
        format!("{base} \u{00b7} {suffix}")
    }
}

/// Merges user file commands and agent commands per `mergeWireCommands` in `live-commands.ts`.
pub(crate) fn merge_wire_commands(
    kettu: &[UserCommand],
    agent: &[SlashCommand],
    agent_name: Option<&str>,
) -> Vec<Value> {
    let mut agent_own: Vec<&SlashCommand> = Vec::new();
    let mut agent_names: HashMap<&str, usize> = HashMap::new();
    for command in agent {
        if !agent_names.contains_key(command.name.as_str()) {
            agent_names.insert(command.name.as_str(), agent_own.len());
            agent_own.push(command);
        }
    }

    let mut counts: HashMap<&str, usize> = HashMap::new();
    for command in kettu {
        *counts.entry(command.name.as_str()).or_insert(0) += 1;
    }

    let mut merged = Vec::new();
    for command in kettu {
        let clash = agent_names.contains_key(command.name.as_str())
            || counts.get(command.name.as_str()).copied().unwrap_or(0) > 1;
        let qualified = if clash {
            format!("user:{}", command.name)
        } else {
            command.name.clone()
        };
        let Some(safe_name) = parse_command_name(&qualified) else {
            continue;
        };
        let mut entry = Map::new();
        entry.insert("name".into(), json!(safe_name));
        entry.insert(
            "description".into(),
            json!(normalize_single_line(&command.description, MAX_DESC_CHARS)),
        );
        if let Some(hint) = command.input_hint.as_deref() {
            let clean_hint = normalize_single_line(hint, MAX_HINT_CHARS);
            if !clean_hint.is_empty() {
                entry.insert("inputHint".into(), json!(clean_hint));
            }
        }
        entry.insert("kind".into(), json!("command"));
        entry.insert("sourceKind".into(), json!("user"));
        merged.push(Value::Object(entry));
        if merged.len() >= MAX_COMMANDS {
            return merged;
        }
    }

    let label = agent_name
        .map(|name| normalize_single_line(name, MAX_SOURCE_LABEL_CHARS))
        .filter(|name| !name.is_empty());

    for command in agent_own {
        let mut entry = Map::new();
        entry.insert("name".into(), json!(command.name));
        entry.insert(
            "description".into(),
            json!(normalize_single_line(&command.description, MAX_DESC_CHARS)),
        );
        if let Some(hint) = command.input_hint.as_deref() {
            let clean_hint = normalize_single_line(hint, MAX_HINT_CHARS);
            if !clean_hint.is_empty() {
                entry.insert("inputHint".into(), json!(clean_hint));
            }
        }
        entry.insert(
            "kind".into(),
            json!(if command.is_skill { "skill" } else { "command" }),
        );
        entry.insert("sourceKind".into(), json!("agent"));
        if let Some(source_label) = &label {
            entry.insert("sourceLabel".into(), json!(source_label));
        }
        merged.push(Value::Object(entry));
        if merged.len() >= MAX_COMMANDS {
            break;
        }
    }

    merged
}

/// Normalizes a filesystem path into a platform comparison key matching `pathKey()`
/// in `src/agent-host/paths.ts`.
pub(crate) fn path_key(path: &Path, is_windows: bool) -> Option<String> {
    let raw = path.to_str()?;
    if raw.is_empty() {
        return None;
    }
    if is_windows {
        let slashed = raw.replace('/', "\\");
        let stripped = if slashed.len() >= 8
            && slashed.as_bytes()[..4] == *b"\\\\?\\"
            && slashed.as_bytes()[4..8].eq_ignore_ascii_case(b"UNC\\")
        {
            format!("\\\\{}", &slashed[8..])
        } else if let Some(rest) = slashed.strip_prefix("\\\\?\\") {
            rest.to_owned()
        } else {
            slashed
        };
        let (prefix, tail) = if let Some(rest) = stripped.strip_prefix("\\\\") {
            ("\\\\", rest)
        } else {
            ("", stripped.as_str())
        };
        let mut collapsed = String::with_capacity(stripped.len());
        collapsed.push_str(prefix);
        let mut prev_sep = !prefix.is_empty();
        for ch in tail.chars() {
            if ch == '\\' {
                if !prev_sep {
                    collapsed.push('\\');
                    prev_sep = true;
                }
            } else {
                collapsed.push(ch);
                prev_sep = false;
            }
        }
        let bytes = collapsed.as_bytes();
        let root_len = if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\'
        {
            3
        } else if !prefix.is_empty() {
            2
        } else {
            0
        };
        let mut end = collapsed.len();
        while end > root_len && collapsed.as_bytes()[end - 1] == b'\\' {
            end -= 1;
        }
        Some(collapsed[..end].to_lowercase())
    } else {
        let mut collapsed = String::with_capacity(raw.len());
        let mut prev_sep = false;
        for ch in raw.chars() {
            if ch == '/' {
                if !prev_sep {
                    collapsed.push('/');
                    prev_sep = true;
                }
            } else {
                collapsed.push(ch);
                prev_sep = false;
            }
        }
        let trimmed = collapsed.trim_end_matches('/');
        if trimmed.is_empty() && collapsed.starts_with('/') {
            Some("/".to_owned())
        } else {
            Some(trimmed.to_owned())
        }
    }
}

pub(crate) fn is_symlink_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

pub(crate) fn is_regular_single_link_file(meta: &Metadata) -> bool {
    if is_symlink_or_reparse(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() > 1 {
            return false;
        }
    }
    true
}

pub(crate) fn validate_profile_dir(profile: &Path) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty() || profile.to_str().is_some_and(|s| s.contains('\0')) {
        return Err("invalid_path");
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

/// Walks each path component under `profile`, rejecting symlinks/reparse points at every step.
pub(crate) fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, Metadata)>, &'static str> {
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err("invalid_path");
        }
        current.push(seg);
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if idx + 1 < segments.len() && !meta.is_dir() {
                    return Err("request_failed");
                }
                if idx + 1 == segments.len() {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("request_failed"),
        }
    }
    Err("invalid_path")
}

pub(crate) fn read_safe_json_rel(
    profile: &Path,
    segments: &[&str],
    max_bytes: u64,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !is_regular_single_link_file(&meta) {
        return Err("operation_restricted");
    }
    if meta.len() > max_bytes {
        return Err("request_failed");
    }
    let file = File::open(&path).map_err(|_| "request_failed")?;
    let mut buf = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() as u64 > max_bytes {
        return Err("request_failed");
    }
    let text = String::from_utf8(buf).map_err(|_| "request_failed")?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let value: Value = serde_json::from_str(trimmed).map_err(|_| "request_failed")?;
    Ok(Some(value))
}
