//! Inline `@` computer (host) mention validation and prompt serialization.
//!
//! Mirrors `native/desktop/preview/live-host-mentions.ts` and `src/shared/host-mentions.ts`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::{INVALID_REQUEST, utf16_len};

const HOST_MENTION_LIMIT: usize = 8;

const SINGLE_HEADER: &str = "Referenced computer (pass the exact `host` value to `start_session`, `list_agents`, `list_sessions`, `send_message`, or `computer_*` tools; omit `host` for local):";
const PLURAL_HEADER: &str = "Referenced computers (pass the exact `host` value to `start_session`, `list_agents`, `list_sessions`, `send_message`, or `computer_*` tools; omit `host` for local):";

const HOST_KEYS: &[&str] = &["marker", "hostId", "name", "hostName", "platform", "status"];

const KNOWN_PLATFORMS: &[&str] = &[
    "aix", "android", "cygwin", "darwin", "freebsd", "haiku", "linux", "netbsd", "openbsd",
    "sunos", "win32",
];

struct HostMentionRef {
    id: String,
    host_id: Option<String>,
    name: String,
    host_name: Option<String>,
    platform: String,
    status: String,
}

fn valid_label(value: &str) -> bool {
    utf16_len(value) <= 128 && !value.trim().is_empty() && !value.chars().any(char::is_control)
}

fn valid_marker(marker: &str) -> bool {
    let Some(inner) = marker.strip_prefix("[@").and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    let count = inner.chars().count();
    (1..=144).contains(&count)
        && !inner
            .chars()
            .any(|c| c == '[' || c == ']' || c.is_control())
}

fn single_line_text(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn sanitize_code_value(raw: &str) -> String {
    single_line_text(raw).replace('`', "'")
}

fn sanitize_marker_part(raw: &str) -> String {
    single_line_text(raw)
        .replace(['[', ']'], "")
        .replace('`', "'")
}

fn collect_reserved_gpui_ids(text: &str) -> HashSet<String> {
    let mut reserved = HashSet::new();
    let mut rest = text;
    while let Some(pos) = rest.find("[[host:gpui") {
        let after = &rest[pos + "[[host:".len()..];
        if let Some(end) = after.find("]]") {
            let candidate = &after[..end];
            if let Some(digits) = candidate.strip_prefix("gpui")
                && !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
            {
                reserved.insert(candidate.to_owned());
            }
            rest = &after[end + 2..];
        } else {
            break;
        }
    }
    reserved
}

/// Validates wire `hostMentions` and expands inline `[@Name]` markers into structured
/// prompt coordinates matching `expandComputerMentions` + `serializeHostMentionsPrompt`.
pub(super) fn expand_computer_mentions(text: &str, raw: &Value) -> Result<String, &'static str> {
    let Some(items) = raw.as_array() else {
        return Err(INVALID_REQUEST);
    };
    if items.is_empty() || items.len() > HOST_MENTION_LIMIT {
        return Err(INVALID_REQUEST);
    }

    let mut working = text.to_owned();
    let reserved = collect_reserved_gpui_ids(&working);
    let mut refs: Vec<HostMentionRef> = Vec::with_capacity(items.len());
    let mut next: usize = 0;
    let mut hits: usize = 0;

    for item in items {
        let Some(obj) = item.as_object() else {
            return Err(INVALID_REQUEST);
        };
        if obj.keys().any(|k| !HOST_KEYS.contains(&k.as_str())) {
            return Err(INVALID_REQUEST);
        }
        let Some(marker) = obj.get("marker").and_then(Value::as_str) else {
            return Err(INVALID_REQUEST);
        };
        if !valid_marker(marker) {
            return Err(INVALID_REQUEST);
        }
        let host_id = match obj.get("hostId") {
            Some(Value::Null) => None,
            Some(Value::String(s)) if valid_label(s) && !s.contains('`') => Some(s.clone()),
            _ => return Err(INVALID_REQUEST),
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            return Err(INVALID_REQUEST);
        };
        if !valid_label(name) {
            return Err(INVALID_REQUEST);
        }
        let host_name = match obj.get("hostName") {
            None => None,
            Some(Value::String(s)) if valid_label(s) => Some(s.clone()),
            Some(_) => return Err(INVALID_REQUEST),
        };
        let Some(platform) = obj.get("platform").and_then(Value::as_str) else {
            return Err(INVALID_REQUEST);
        };
        if !KNOWN_PLATFORMS.contains(&platform) {
            return Err(INVALID_REQUEST);
        }
        let Some(status) = obj.get("status").and_then(Value::as_str) else {
            return Err(INVALID_REQUEST);
        };
        if !matches!(status, "online" | "standby") {
            return Err(INVALID_REQUEST);
        }

        let match_count = working.matches(marker).count();
        if match_count == 0 {
            return Err(INVALID_REQUEST);
        }
        hits = hits.saturating_add(match_count);
        if hits > HOST_MENTION_LIMIT {
            return Err(INVALID_REQUEST);
        }

        let id = loop {
            next += 1;
            let candidate = format!("gpui{next}");
            if !reserved.contains(&candidate) {
                break candidate;
            }
        };
        let token = format!("[[host:{id}]]");
        working = working.replace(marker, &token);

        refs.push(HostMentionRef {
            id,
            host_id,
            name: name.to_owned(),
            host_name,
            platform: platform.to_owned(),
            status: status.to_owned(),
        });
    }

    Ok(serialize_host_mentions_prompt(&working, &refs))
}

fn is_token_id_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn format_host_mention_line(entry: &HostMentionRef, marker: &str) -> String {
    let host_value = entry.host_id.as_deref().unwrap_or("local");
    let mut fields = vec![
        format!("`host`: `{}`", sanitize_code_value(host_value)),
        format!("`name`: `{}`", sanitize_code_value(&entry.name)),
        format!("`platform`: `{}`", sanitize_code_value(&entry.platform)),
    ];
    if let Some(ref hn) = entry.host_name {
        let single_hn = single_line_text(hn);
        if !single_hn.is_empty() && single_hn != single_line_text(&entry.name) {
            fields.push(format!("`hostName`: `{}`", sanitize_code_value(hn)));
        }
    }
    fields.push(format!("`status`: `{}`", entry.status));
    format!("- {marker} ({})", fields.join(", "))
}

fn serialize_host_mentions_prompt(text: &str, refs: &[HostMentionRef]) -> String {
    if refs.is_empty() || !text.contains("[[host:") {
        return text.to_owned();
    }
    let by_id: HashMap<&str, &HostMentionRef> = refs.iter().map(|r| (r.id.as_str(), r)).collect();

    let mut matches: Vec<(usize, usize, &HostMentionRef)> = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = text[cursor..].find("[[host:") {
        let start = cursor + rel;
        let id_start = start + "[[host:".len();
        let Some(end_rel) = text[id_start..].find("]]") else {
            break;
        };
        let id_end = id_start + end_rel;
        let token_id = &text[id_start..id_end];
        if !token_id.is_empty() && token_id.bytes().all(is_token_id_char) {
            if let Some(&entry) = by_id.get(token_id) {
                matches.push((start, id_end + 2, entry));
            }
            cursor = id_end + 2;
        } else {
            cursor = id_start;
        }
    }
    if matches.is_empty() {
        return text.to_owned();
    }

    let mut coord_to_marker: HashMap<&str, String> = HashMap::new();
    let mut used_markers: HashSet<String> = HashSet::new();
    let mut unique_entries: Vec<(&HostMentionRef, String)> = Vec::new();

    let mut body = String::with_capacity(text.len());
    let mut pos = 0usize;
    for (from, to, entry) in matches {
        body.push_str(&text[pos..from]);
        let coord_key = entry.host_id.as_deref().unwrap_or("__local__");
        let marker = if let Some(existing) = coord_to_marker.get(coord_key) {
            existing.clone()
        } else {
            let base = sanitize_marker_part(&entry.name);
            let mut candidate = format!("[@{base}]");
            if used_markers.contains(&candidate) {
                let mut n = 2usize;
                while used_markers.contains(&format!("[@{base} #{n}]")) {
                    n += 1;
                }
                candidate = format!("[@{base} #{n}]");
            }
            used_markers.insert(candidate.clone());
            coord_to_marker.insert(coord_key, candidate.clone());
            unique_entries.push((entry, candidate.clone()));
            candidate
        };
        body.push_str(&marker);
        pos = to;
    }
    body.push_str(&text[pos..]);

    let header = if unique_entries.len() == 1 {
        SINGLE_HEADER
    } else {
        PLURAL_HEADER
    };
    let mut block_lines = Vec::with_capacity(1 + unique_entries.len());
    block_lines.push(header.to_owned());
    for (entry, marker) in unique_entries {
        block_lines.push(format_host_mention_line(entry, &marker));
    }
    let block = block_lines.join("\n");
    let trimmed_body = body.trim_end();
    if !trimmed_body.trim().is_empty() {
        format!("{trimmed_body}\n\n{block}")
    } else {
        block
    }
}
