use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::fs_safe::{
    ERR_RECOVERY, ERR_RESTRICTED, HOST_IS_WINDOWS, MAX_SETTINGS_JSON_BYTES, ResultOf,
    canonical_existing_dir, folder_gone, read_optional_json, strip_windows_prefix,
};

pub(super) const LEFT_STATE_FILES: &[&str] = &[
    "dispatches.json",
    "browser-origins.json",
    "project-move-result.json",
    "project-moves.json",
];

const TEXT_KEYS: &[&str] = &[
    "answer",
    "before",
    "body",
    "botContext",
    "brief",
    "caption",
    "command",
    "comment",
    "comments",
    "content",
    "description",
    "detail",
    "details",
    "draft",
    "error",
    "goal",
    "hint",
    "howToAsk",
    "html",
    "instruction",
    "instructions",
    "label",
    "markdown",
    "message",
    "name",
    "note",
    "notes",
    "outcome",
    "output",
    "prompt",
    "question",
    "quote",
    "reason",
    "result",
    "stderr",
    "stdout",
    "summary",
    "systemPromptAppend",
    "text",
    "thought",
    "title",
    "yaml",
];

const TEXT_ENDINGS: &[&str] = &[
    "Answer",
    "Body",
    "Comment",
    "Description",
    "Detail",
    "Excerpt",
    "Instruction",
    "Instructions",
    "Label",
    "Markdown",
    "Message",
    "Name",
    "Note",
    "Notes",
    "Output",
    "Preview",
    "Prompt",
    "Question",
    "Reason",
    "Summary",
    "Text",
    "Title",
];

#[derive(Clone, Debug)]
pub(super) struct PathMove {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) is_windows: bool,
}

#[derive(Clone, Debug)]
pub(super) struct KnownProject {
    pub(super) path: String,
    pub(super) folders: Vec<String>,
}

pub(super) fn is_state_move_json(file_name: &str) -> bool {
    file_name.ends_with(".json")
        && !LEFT_STATE_FILES.contains(&file_name)
        && !file_name.contains(".corrupt-")
        && !file_name.starts_with("project-move")
}

pub(super) fn is_absolute_path(value: &str, is_windows: bool) -> bool {
    if value.is_empty() || value.contains('\0') {
        return false;
    }
    if is_windows {
        let b = value.as_bytes();
        (b.len() >= 3
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b[2] == b'\\' || b[2] == b'/'))
            || (b.len() >= 3
                && (b[0] == b'\\' || b[0] == b'/')
                && (b[1] == b'\\' || b[1] == b'/')
                && b[2] != b'\\'
                && b[2] != b'/')
    } else {
        value.starts_with('/')
    }
}

fn resolve_segments(segs: &[&str], sep: char) -> String {
    let mut stack: Vec<&str> = Vec::with_capacity(segs.len());
    for &seg in segs {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop();
        } else {
            stack.push(seg);
        }
    }
    let sep_str = if sep == '\\' { "\\" } else { "/" };
    stack.join(sep_str)
}

pub(super) fn normalize_preserving_case(value: &str, is_windows: bool) -> String {
    if is_windows {
        let cleaned = strip_windows_prefix(value);
        let bytes = cleaned.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            let root = format!("{}:\\", bytes[0] as char);
            let rest = cleaned[2..].trim_start_matches('\\');
            let segs: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
            let joined = resolve_segments(&segs, '\\');
            if joined.is_empty() {
                root
            } else {
                format!("{root}{joined}")
            }
        } else if let Some(unc) = cleaned.strip_prefix(r"\\") {
            let mut parts = unc.split('\\').filter(|s| !s.is_empty());
            if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
                let tail: Vec<&str> = parts.collect();
                let joined = resolve_segments(&tail, '\\');
                if joined.is_empty() {
                    format!(r"\\{server}\{share}")
                } else {
                    format!(r"\\{server}\{share}\{joined}")
                }
            } else {
                cleaned
            }
        } else {
            cleaned
        }
    } else {
        let segs: Vec<&str> = value.split('/').filter(|s| !s.is_empty()).collect();
        let joined = resolve_segments(&segs, '/');
        if value.starts_with('/') {
            if joined.is_empty() {
                "/".to_owned()
            } else {
                format!("/{joined}")
            }
        } else {
            joined
        }
    }
}

pub(super) fn path_key(value: &str, is_windows: bool) -> String {
    let norm = normalize_preserving_case(value, is_windows);
    if is_windows {
        let trimmed = trim_trailing_win_seps(&norm);
        trimmed.to_lowercase()
    } else if norm.len() > 1 {
        norm.trim_end_matches('/').to_owned()
    } else {
        norm
    }
}

fn trim_trailing_win_seps(norm: &str) -> &str {
    let bytes = norm.as_bytes();
    if bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        return norm;
    }
    if norm.starts_with(r"\\") {
        return norm.trim_end_matches('\\');
    }
    let trimmed = norm.trim_end_matches('\\');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        norm
    } else {
        trimmed
    }
}

pub(super) fn is_inside(value: &str, root: &str, is_windows: bool) -> bool {
    if !is_absolute_path(value, is_windows) || !is_absolute_path(root, is_windows) {
        return false;
    }
    let sep = if is_windows { '\\' } else { '/' };
    let val_key = path_key(value, is_windows);
    let root_key = path_key(root, is_windows);
    if val_key == root_key {
        return false;
    }
    let prefix = if root_key.ends_with(sep) {
        root_key
    } else {
        format!("{root_key}{sep}")
    };
    val_key.starts_with(&prefix)
}

pub(super) fn folder_name(path_str: &str) -> &str {
    let trimmed = path_str.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return path_str;
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) if idx + 1 < trimmed.len() => &trimmed[idx + 1..],
        _ => trimmed,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn encode_uri_component(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for &b in segment.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encode_uri_segments(value: &str) -> String {
    value
        .split('/')
        .map(|seg| {
            let bytes = seg.as_bytes();
            if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                seg.to_owned()
            } else {
                encode_uri_component(seg)
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn move_uri(value: &str, mv: &PathMove) -> Option<String> {
    let local = value.get(7..)?;
    let end = local.find(['?', '#']).unwrap_or(local.len());
    let pathname = &local[..end];
    let decoded = percent_decode(pathname)?;
    let target_input = if mv.is_windows {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            &decoded[1..]
        } else {
            decoded.as_str()
        }
    } else {
        decoded.as_str()
    };
    let moved = move_path(target_input, mv)?;
    let slashed = if mv.is_windows {
        moved.replace('\\', "/")
    } else {
        moved
    };
    let bytes = slashed.as_bytes();
    let lead = if mv.is_windows
        && bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
    {
        "/"
    } else {
        ""
    };
    Some(format!(
        "file://{lead}{}{}",
        encode_uri_segments(&slashed),
        &local[end..]
    ))
}

fn stays_within_root(rest: &str) -> bool {
    let mut depth: isize = 0;
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            depth -= 1;
            if depth < 0 {
                return false;
            }
        } else {
            depth += 1;
        }
    }
    true
}

fn relative_suffix_preserving_case(base: &str, value: &str, is_windows: bool) -> String {
    let sep = if is_windows { '\\' } else { '/' };
    let norm_base = normalize_preserving_case(base, is_windows);
    let norm_val = normalize_preserving_case(value, is_windows);
    let base_count = norm_base.split(sep).filter(|s| !s.is_empty()).count();
    let val_segs: Vec<&str> = norm_val.split(sep).filter(|s| !s.is_empty()).collect();
    if val_segs.len() <= base_count {
        String::new()
    } else {
        val_segs[base_count..].join(if is_windows { "\\" } else { "/" })
    }
}

pub(super) fn move_path(value: &str, mv: &PathMove) -> Option<String> {
    if value.len() >= 7 && value.as_bytes()[..7].eq_ignore_ascii_case(b"file://") {
        return move_uri(value, mv);
    }
    if !is_absolute_path(value, mv.is_windows) {
        return None;
    }
    let sep = if mv.is_windows { '\\' } else { '/' };
    let from_key = path_key(&mv.from, mv.is_windows);
    let val_key = path_key(value, mv.is_windows);
    if val_key == from_key {
        return Some(mv.to.clone());
    }
    let base = if from_key.ends_with(sep) {
        from_key.clone()
    } else {
        format!("{from_key}{sep}")
    };
    if !val_key.starts_with(&base) {
        return None;
    }

    if !mv.is_windows {
        let lead = mv.from.trim_end_matches('/');
        let prefix = if lead.is_empty() {
            "/".to_owned()
        } else {
            format!("{lead}/")
        };
        if let Some(rest) = value.strip_prefix(&prefix) {
            if rest.is_empty() {
                return Some(mv.to.clone());
            }
            if stays_within_root(rest) {
                return Some(format!("{}/{rest}", mv.to.trim_end_matches('/')));
            }
        }
    }

    let rest = relative_suffix_preserving_case(&mv.from, value, mv.is_windows);
    let moved = if rest.is_empty() {
        mv.to.clone()
    } else {
        let to_trimmed = mv.to.trim_end_matches(['/', '\\']);
        format!("{to_trimmed}{sep}{rest}")
    };
    if mv.is_windows && !value.contains('\\') {
        Some(moved.replace('\\', "/"))
    } else {
        Some(moved)
    }
}

fn move_key(raw_key: &str, mv: &PathMove) -> Option<String> {
    let moved = move_path(raw_key, mv)?;
    if mv.is_windows && raw_key == path_key(raw_key, true) {
        Some(path_key(&moved, true))
    } else {
        Some(moved)
    }
}

fn is_text_key(k: &str) -> bool {
    TEXT_KEYS.contains(&k) || TEXT_ENDINGS.iter().any(|ending| k.ends_with(ending))
}

fn is_written(item: &Value) -> bool {
    item.is_string()
        || item
            .as_array()
            .is_some_and(|arr| !arr.is_empty() && arr.iter().all(Value::is_string))
}

fn on_other_computer(obj: &Map<String, Value>) -> bool {
    obj.get("hostId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty())
        || obj
            .get("targetHostId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
}

pub(super) fn move_json(value: &Value, mv: &PathMove) -> Option<Value> {
    match value {
        Value::String(s) => {
            if s.contains(['\r', '\n']) {
                return None;
            }
            move_path(s, mv).filter(|next| next != s).map(Value::String)
        }
        Value::Array(arr) => {
            let mut changed = false;
            let mut next = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(updated) = move_json(item, mv) {
                    changed = true;
                    next.push(updated);
                } else {
                    next.push(item.clone());
                }
            }
            changed.then_some(Value::Array(next))
        }
        Value::Object(obj) => {
            if on_other_computer(obj) {
                return None;
            }
            let mut changed = false;
            let mut entries: Vec<(String, bool, Value)> = Vec::with_capacity(obj.len());
            let mut moved_keys = HashSet::new();
            for (k, item) in obj {
                let next_key = if k.contains(['\r', '\n']) {
                    None
                } else {
                    move_key(k, mv)
                };
                let kept = k == "remoteStartedBy" || (is_text_key(k) && is_written(item));
                let next_item = if kept { None } else { move_json(item, mv) };
                if let Some(ref nk) = next_key {
                    moved_keys.insert(nk.clone());
                    if nk != k {
                        changed = true;
                    }
                }
                if next_item.is_some() {
                    changed = true;
                }
                let key_moved = next_key.is_some();
                entries.push((
                    next_key.unwrap_or_else(|| k.clone()),
                    key_moved,
                    next_item.unwrap_or_else(|| item.clone()),
                ));
            }
            if !changed {
                return None;
            }
            let mut out = Map::with_capacity(entries.len());
            let mut taken = HashSet::new();
            for (k, moved, item) in entries {
                if (!moved && moved_keys.contains(&k)) || !taken.insert(k.clone()) {
                    continue;
                }
                out.insert(k, item);
            }
            Some(Value::Object(out))
        }
        _ => None,
    }
}

fn normalize_repository_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim().replace('\\', "/");
    let stripped = trimmed.trim_matches('/');
    if stripped.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        parts.push(seg);
    }
    Some(parts.join("/"))
}

fn without_extra(project: &mut Value, own: &str, is_windows: bool) {
    let Some(folders_val) = project.get("folders").and_then(Value::as_array) else {
        return;
    };
    let own_key = path_key(own, is_windows);
    let kept: Vec<Value> = folders_val
        .iter()
        .filter(|entry| {
            entry
                .as_str()
                .is_none_or(|f| path_key(f, is_windows) != own_key)
        })
        .cloned()
        .collect();
    if kept.len() == folders_val.len() {
        return;
    }
    if let Some(obj) = project.as_object_mut() {
        if kept.is_empty() {
            obj.remove("folders");
        } else {
            obj.insert("folders".to_owned(), Value::Array(kept));
        }
    }
    if let Some(rem) = project
        .get("rememberedRepositories")
        .and_then(Value::as_array)
        .cloned()
    {
        let mut next = Vec::with_capacity(rem.len());
        for entry in rem {
            let Some(s) = entry.as_str() else {
                next.push(entry);
                continue;
            };
            if !is_absolute_path(s, is_windows) {
                next.push(entry);
                continue;
            }
            if path_key(s, is_windows) == own_key {
                continue;
            }
            if !is_inside(s, own, is_windows) {
                next.push(entry);
                continue;
            }
            let tail = relative_suffix_preserving_case(own, s, is_windows);
            if let Some(rel) = normalize_repository_path(&tail) {
                next.push(Value::String(rel));
            }
        }
        if let Some(obj) = project.as_object_mut() {
            if next.is_empty() {
                obj.remove("rememberedRepositories");
            } else {
                obj.insert("rememberedRepositories".to_owned(), Value::Array(next));
            }
        }
    }
}

fn with_own_folder(before: &Value, mut after: Value, mv: &PathMove) -> Value {
    let Some(old_projects) = before.get("projects").and_then(Value::as_array) else {
        return after;
    };
    let Some(new_projects) = after.get_mut("projects").and_then(Value::as_array_mut) else {
        return after;
    };
    for (idx, project) in new_projects.iter_mut().enumerate() {
        let Some(was) = old_projects.get(idx) else {
            continue;
        };
        let Some(was_path) = was.get("path").and_then(Value::as_str) else {
            continue;
        };
        let Some(cur_path) = project
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        if cur_path == was_path {
            without_extra(project, &mv.to, mv.is_windows);
            continue;
        }
        let derived = project.get("customName").and_then(Value::as_bool) != Some(true)
            && project.get("name").and_then(Value::as_str) == Some(folder_name(was_path));
        if derived {
            project["name"] = json!(folder_name(&cur_path));
        }
        without_extra(project, &cur_path, mv.is_windows);
    }
    after
}

fn session_effective_folder(session: &Value) -> Option<&str> {
    if let Some(wt) = session.get("worktree").and_then(Value::as_object) {
        if let Some(cwd) = wt.get("cwd").and_then(Value::as_str) {
            return Some(cwd);
        }
        if let Some(path) = wt.get("path").and_then(Value::as_str) {
            return Some(path);
        }
    }
    session.get("projectPath").and_then(Value::as_str)
}

fn with_moved_folders(before: &Value, mut after: Value) -> Value {
    let Some(old_sessions) = before.get("sessions").and_then(Value::as_array) else {
        return after;
    };
    let Some(new_sessions) = after.get_mut("sessions").and_then(Value::as_array_mut) else {
        return after;
    };
    for (idx, session) in new_sessions.iter_mut().enumerate() {
        let Some(was) = old_sessions.get(idx) else {
            continue;
        };
        if session_effective_folder(session) != session_effective_folder(was) {
            session["folderMoved"] = json!(true);
        }
    }
    after
}

fn json_map(val: Option<&Value>) -> Map<String, Value> {
    val.and_then(Value::as_object).cloned().unwrap_or_default()
}

fn string_list(val: Option<&Value>) -> Vec<String> {
    val.and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn merge_refused_map(moved: Option<&Value>, own: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in json_map(moved) {
        if v == Value::Bool(false) {
            out.insert(k, v);
        }
    }
    for (k, v) in json_map(own) {
        out.insert(k, v);
    }
    out
}

fn merge_named_answers(
    moved: &Map<String, Value>,
    own: &Map<String, Value>,
) -> (Vec<String>, Vec<String>) {
    let use_list = string_list(own.get("use"));
    let mut skip = Vec::new();
    let mut seen = HashSet::new();
    for item in string_list(own.get("skip")) {
        if seen.insert(item.clone()) {
            skip.push(item);
        }
    }
    for item in string_list(moved.get("skip")) {
        if !use_list.contains(&item) && seen.insert(item.clone()) {
            skip.push(item);
        }
    }
    (use_list, skip)
}

fn merge_mcp_answers(moved: &Map<String, Value>, own: &Map<String, Value>) -> Option<Value> {
    let mut next = own.clone();
    for key_name in ["servers", "earlier"] {
        let kept = merge_refused_map(moved.get(key_name), own.get(key_name));
        if !kept.is_empty() {
            next.insert(key_name.to_owned(), Value::Object(kept));
        } else {
            next.remove(key_name);
        }
    }
    let moved_named = json_map(moved.get("named"));
    let own_named = json_map(own.get("named"));
    let (named_use, named_skip) = merge_named_answers(&moved_named, &own_named);
    if !named_use.is_empty() || !named_skip.is_empty() {
        next.insert(
            "named".to_owned(),
            json!({"use": named_use, "skip": named_skip}),
        );
    } else {
        next.remove("named");
    }
    let (first_use, first_skip) = merge_named_answers(moved, own);
    if !first_use.is_empty() || !first_skip.is_empty() {
        next.insert("use".to_owned(), json!(first_use));
        next.insert("skip".to_owned(), json!(first_skip));
    }
    if next.is_empty() {
        return None;
    }
    if (moved.contains_key("servers") || own.contains_key("servers"))
        && !next.contains_key("servers")
    {
        next.insert("servers".to_owned(), Value::Object(Map::new()));
    }
    Some(Value::Object(next))
}

fn merge_hooks_answers(moved: &Map<String, Value>, own: &Map<String, Value>) -> Option<Value> {
    if moved.get("decision").is_some_and(Value::is_string)
        || own.get("decision").is_some_and(Value::is_string)
    {
        if own.get("decision").is_some_and(Value::is_string) {
            return Some(Value::Object(own.clone()));
        }
        return (moved.get("decision").and_then(Value::as_str) == Some("skip"))
            .then(|| Value::Object(moved.clone()));
    }
    let mut next = Map::new();
    for (k, v) in moved {
        if v.get("decision").and_then(Value::as_str) == Some("skip") {
            next.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in own {
        next.insert(k.clone(), v.clone());
    }
    (!next.is_empty()).then_some(Value::Object(next))
}

fn moved_answers(file_name: &str, value: &Value, mv: &PathMove) -> Option<Value> {
    let is_mcp = file_name == "project-mcp.json";
    let is_hooks = file_name == "project-hooks.json";
    if !is_mcp && !is_hooks {
        return None;
    }
    let obj = value.as_object()?;
    let folders_obj = obj.get("folders")?.as_object()?;
    let mut folders = Map::new();
    let mut moved_entries: Vec<(String, Map<String, Value>)> = Vec::new();
    for (folder, answers) in folders_obj {
        if let Some(to) = move_key(folder, mv) {
            moved_entries.push((to, json_map(Some(answers))));
        } else {
            folders.insert(folder.clone(), answers.clone());
        }
    }
    if moved_entries.is_empty() {
        return None;
    }
    for (to, moved_map) in moved_entries {
        let own_map = json_map(folders.get(&to));
        let merged = if is_mcp {
            merge_mcp_answers(&moved_map, &own_map)
        } else {
            merge_hooks_answers(&moved_map, &own_map)
        };
        if let Some(next_val) = merged {
            folders.insert(to, next_val);
        } else {
            folders.remove(&to);
        }
    }
    let mut out = obj.clone();
    out.insert("folders".to_owned(), Value::Object(folders));
    Some(Value::Object(out))
}

pub(super) fn moved_file(file_name: &str, value: &Value, mv: &PathMove) -> Option<Value> {
    if matches!(file_name, "project-mcp.json" | "project-hooks.json") {
        return moved_answers(file_name, value, mv);
    }
    let moved = move_json(value, mv)?;
    Some(match file_name {
        "projects.json" => with_own_folder(value, moved, mv),
        "sessions.json" => with_moved_folders(value, moved),
        _ => moved,
    })
}

fn rewrite_projects_scope(item: &mut Value, mv: &PathMove) -> bool {
    let Some(paths) = item
        .get("projects")
        .and_then(Value::as_object)
        .and_then(|p| p.get("paths"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    let mut changed = false;
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(paths.len());
    for entry in paths {
        let Some(s) = entry.as_str() else {
            out.push(entry.clone());
            continue;
        };
        let next = if let Some(moved) = move_path(s, mv) {
            if moved != s {
                changed = true;
            }
            moved
        } else {
            s.to_owned()
        };
        if seen.insert(next.clone()) {
            out.push(Value::String(next));
        } else {
            changed = true;
        }
    }
    if changed && let Some(p) = item.get_mut("projects").and_then(Value::as_object_mut) {
        p.insert("paths".to_owned(), Value::Array(out));
    }
    changed
}

fn rewrite_mcp_source(source: &mut Value, mv: &PathMove) -> bool {
    let Some(obj) = source.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    for field in ["path", "project"] {
        if let Some(s) = obj.get(field).and_then(Value::as_str).map(str::to_owned)
            && let Some(moved) = move_path(&s, mv)
            && moved != s
        {
            obj.insert(field.to_owned(), Value::String(moved));
            changed = true;
        }
    }
    changed
}

pub(super) fn marketplace_after(
    settings: &Value,
    move_id: &str,
    mv: &PathMove,
) -> ResultOf<Option<Value>> {
    let obj = settings.as_object().ok_or(ERR_RECOVERY)?;
    let mut followed: Vec<String> = match obj.get("projectMoves") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or(ERR_RECOVERY))
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(ERR_RECOVERY),
    };
    if followed.iter().any(|id| id == move_id) {
        return Ok(None);
    }
    let mut next = obj.clone();
    if let Some(market) = next.get_mut("marketplace").and_then(Value::as_object_mut) {
        if let Some(servers) = market.get_mut("mcp").and_then(Value::as_array_mut) {
            for server in servers {
                let _ = rewrite_projects_scope(server, mv);
                if let Some(list) = server.get_mut("importedFrom").and_then(Value::as_array_mut) {
                    for src in list {
                        let _ = rewrite_mcp_source(src, mv);
                    }
                }
                if let Some(src) = server.get_mut("importedWith") {
                    let _ = rewrite_mcp_source(src, mv);
                }
            }
        }
        if let Some(skills) = market.get_mut("skills").and_then(Value::as_array_mut) {
            for skill in skills {
                let _ = rewrite_projects_scope(skill, mv);
                if skill.get("source").and_then(Value::as_str) == Some("local")
                    && let Some(origin) = skill
                        .get("origin")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                    && let Some(moved) = move_path(&origin, mv)
                    && moved != origin
                {
                    skill["origin"] = Value::String(moved);
                }
            }
        }
    }
    followed.push(move_id.to_owned());
    next.insert("projectMoves".to_owned(), json!(followed));
    Ok(Some(Value::Object(next)))
}

pub(super) fn project_memory_dir_name(project_path: &str, is_windows: bool) -> String {
    let k = path_key(project_path, is_windows);
    let digest = Sha256::digest(k.as_bytes());
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        hex.push_str(&format!("{byte:02x}"));
    }
    let raw_base = folder_name(project_path);
    let mut sanitized = String::new();
    let mut prev_dash = false;
    for ch in raw_base.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            sanitized.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            sanitized.push('-');
            prev_dash = true;
        }
    }
    let trimmed = sanitized.trim_start_matches(['.', '-']);
    let prefix: String = trimmed.chars().take(40).collect();
    let base = if prefix.is_empty() {
        "project"
    } else {
        prefix.as_str()
    };
    format!("{base}-{hex}")
}

fn canonical_best_effort(path_str: &str) -> String {
    canonical_existing_dir(path_str)
        .unwrap_or_else(|| normalize_preserving_case(path_str, HOST_IS_WINDOWS))
}

fn resolve_root_variants(root: &Path, is_windows: bool) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(raw) = root.to_str() {
        out.push(path_key(raw, is_windows));
    }
    if let Ok(real) = fs::canonicalize(root)
        && let Some(raw) = real.to_str()
    {
        let k = path_key(raw, is_windows);
        if !out.contains(&k) {
            out.push(k);
        }
    }
    out
}

pub(super) fn is_restricted_target(profile: &Path, target: &str) -> ResultOf<bool> {
    let target_key = path_key(target, HOST_IS_WINDOWS);
    for root in resolve_root_variants(&profile.join("bots"), HOST_IS_WINDOWS) {
        if target_key == root || is_inside(target, &root, HOST_IS_WINDOWS) {
            return Ok(true);
        }
    }
    if let Some(settings) =
        read_optional_json(profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)?
        && let Some(general) = settings.get("general").and_then(Value::as_object)
    {
        let subdirs = general
            .get("scratchSessionSubdirs")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !subdirs
            && let Some(root) = general
                .get("scratchRoot")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            && resolve_root_variants(Path::new(root), HOST_IS_WINDOWS).contains(&target_key)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn move_refusal(
    from: &str,
    to: &str,
    projects: &[KnownProject],
) -> (String, Option<&'static str>) {
    let Some(target) = canonical_existing_dir(to) else {
        return (to.to_owned(), Some("missing"));
    };
    let source = canonical_best_effort(from);
    let target_key = path_key(&target, HOST_IS_WINDOWS);
    let source_key = path_key(&source, HOST_IS_WINDOWS);
    if target_key == source_key {
        return (target, Some("same"));
    }
    if is_inside(&target, &source, HOST_IS_WINDOWS) {
        return (target, Some("inside"));
    }
    if is_inside(&source, &target, HOST_IS_WINDOWS) {
        return (target, Some("contains"));
    }

    let mv = PathMove {
        from: from.to_owned(),
        to: target.clone(),
        is_windows: HOST_IS_WINDOWS,
    };
    let mut staying: HashSet<String> = HashSet::new();
    let mut landing: Vec<String> = Vec::new();
    let mut extras: HashSet<String> = HashSet::new();

    for project in projects {
        let next = move_path(&project.path, &mv);
        let is_self = path_key(&project.path, HOST_IS_WINDOWS) == path_key(from, HOST_IS_WINDOWS);
        if let Some(moved) = next {
            landing.push(moved);
        } else {
            staying.insert(path_key(
                &canonical_best_effort(&project.path),
                HOST_IS_WINDOWS,
            ));
        }
        for folder in &project.folders {
            if move_path(folder, &mv).is_some() {
                continue;
            }
            let fkey = path_key(&canonical_best_effort(folder), HOST_IS_WINDOWS);
            if fkey == target_key && (is_self || folder_gone(&project.path)) {
                continue;
            }
            extras.insert(fkey);
        }
    }

    for folder in landing {
        let lkey = path_key(&canonical_best_effort(&folder), HOST_IS_WINDOWS);
        if staying.contains(&lkey) {
            return (target, Some("project"));
        }
        if extras.contains(&lkey) {
            return (target, Some("extra"));
        }
    }

    (target, None)
}

pub(super) fn parse_known_projects(value: &Value) -> ResultOf<Vec<KnownProject>> {
    let obj = value.as_object().ok_or(ERR_RECOVERY)?;
    let arr = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(ERR_RECOVERY)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(pobj) = item.as_object() else {
            continue;
        };
        let Some(path) = pobj.get("path").and_then(Value::as_str) else {
            continue;
        };
        let Some(_name) = pobj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let folders = pobj
            .get("folders")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        out.push(KnownProject {
            path: path.to_owned(),
            folders,
        });
    }
    Ok(out)
}

pub(super) fn validate_profile_target_path(raw: &str) -> ResultOf<()> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(ERR_RESTRICTED);
    }
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Err(ERR_RESTRICTED);
    }
    if !is_absolute_path(raw, HOST_IS_WINDOWS) {
        return Err(ERR_RESTRICTED);
    }
    Ok(())
}
