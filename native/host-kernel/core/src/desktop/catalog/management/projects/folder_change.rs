use super::*;
use crate::desktop::agents::catalog::find_harness;
use rusqlite::{Connection, OpenFlags, params};
use sha2::{Digest, Sha256};

const SPARE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_FOLDER_CHANGE_PATH_UTF16: usize = 4_096;
const MAX_FOLDER_CHANGE_WORKTREES: usize = 128;
const MAX_FOLDER_CHANGE_AGENTS: usize = 64;
const DB_BUSY_MS: u64 = 5_000;
const PAGES_PER_ROW: u64 = 4;

const LEFT_STATE_FILES: &[&str] = &[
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

const RESUMES_FROM_ANY_FOLDER: &[&str] = &["claude-code", "codex", "opencode"];

#[derive(Clone)]
pub(super) struct PathMove {
    pub(super) from: String,
    pub(super) to: String,
    pub(super) is_windows: bool,
}

fn parse_last_move(raw: &Value) -> ResultOf<Value> {
    let obj = raw.as_object().ok_or(FAILED)?;
    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "id" | "from" | "to" | "at" | "ok" | "error"))
    {
        return Err(FAILED);
    }
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && !has_control_char(s) && utf16_len(s) <= 200)
        .ok_or(FAILED)?;
    let from = obj
        .get("from")
        .and_then(Value::as_str)
        .filter(|s| {
            !has_control_char(s)
                && utf16_len(s) <= MAX_PATH_UTF16
                && is_absolute_path(s, HOST_IS_WINDOWS)
        })
        .ok_or(FAILED)?;
    let to = obj
        .get("to")
        .and_then(Value::as_str)
        .filter(|s| {
            !has_control_char(s)
                && utf16_len(s) <= MAX_PATH_UTF16
                && is_absolute_path(s, HOST_IS_WINDOWS)
        })
        .ok_or(FAILED)?;
    let _at = obj
        .get("at")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .ok_or(FAILED)?;
    let ok = obj.get("ok").and_then(Value::as_bool).ok_or(FAILED)?;
    let error = match obj.get("error") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if has_control_char(s) {
                return Err(FAILED);
            }
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                let redacted = crate::desktop::files::redact_log_text(trimmed);
                let final_err = redacted.trim();
                (!final_err.is_empty()).then(|| final_err.to_owned())
            }
        }
        Some(_) => return Err(FAILED),
    };
    let mut out = json!({
        "id": id,
        "path": from,
        "to": to,
        "ok": ok,
    });
    if let Some(msg) = error {
        out["error"] = Value::String(msg);
    }
    Ok(out)
}

pub(super) fn read(profile: &Path, data: &Value) -> ResultOf<Value> {
    fields(data, &[])?;
    let profile_exists = validate_profile_root(profile)?;
    if !profile_exists {
        return Ok(json!({
            "action": "folderChange",
            "change": {
                "current": Value::Null,
                "last": Value::Null,
            },
            "renewing": false,
            "slowStart": false,
            "stuck": Value::Null,
        }));
    }
    if probe_rel_entry(profile, &["update-resume.json"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
    {
        return Err("conflict");
    }
    let last = match read_safe_json(
        profile,
        &["state", "project-move-result.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        Some(raw) => parse_last_move(&raw)?,
        None => Value::Null,
    };
    Ok(json!({
        "action": "folderChange",
        "change": {
            "current": Value::Null,
            "last": last,
        },
        "renewing": false,
        "slowStart": false,
        "stuck": Value::Null,
    }))
}

pub(super) fn cancel(profile: &Path, data: &Value) -> ResultOf<Value> {
    fields(data, &[])?;
    check_host_pending_state(profile)?;
    Ok(json!({
        "action": "cancelFolderChange",
        "cancelled": true,
    }))
}

// -----------------------------------------------------------------------------
// Path and stored JSON rewriting (mirrors src/agent-host/project-move/rule.ts,
// src/shared/stored-paths.ts, answers.ts, settings.ts, and rows.ts)
// -----------------------------------------------------------------------------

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
            out.push_str(&format!("%{:02X}", b));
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
    let local = value.get(7..)?; // strip `file://`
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

fn normalize_preserving_case(value: &str, is_windows: bool) -> String {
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

/// Rewrites all stored paths inside `value`. Returns `Some(updated)` only when at least one key
/// or value changed; returns `None` when untouched.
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
    if kept.is_empty() {
        forget(project, "folders");
    } else {
        project["folders"] = Value::Array(kept);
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
        set_optional(
            project,
            "rememberedRepositories",
            (!next.is_empty()).then_some(Value::Array(next)),
        );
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
            && project.get("name").and_then(Value::as_str) == Some(name(was_path));
        if derived {
            project["name"] = json!(name(&cur_path));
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

fn moved_file(file_name: &str, value: &Value, mv: &PathMove) -> Option<Value> {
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

fn marketplace_after(settings: &Value, move_id: &str, mv: &PathMove) -> ResultOf<Option<Value>> {
    let obj = settings.as_object().ok_or(FAILED)?;
    let mut followed: Vec<String> = match obj.get("projectMoves") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|v| v.as_str().map(str::to_owned).ok_or(FAILED))
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(FAILED),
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

// -----------------------------------------------------------------------------
// Folder gone, refusal checks, free space, and counts
// -----------------------------------------------------------------------------

fn folder_gone(folder: &str) -> bool {
    let probe = |p: &Path| -> Result<Option<fs::Metadata>, ()> {
        match fs::metadata(p) {
            Ok(meta) => Ok(Some(meta)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                match fs::symlink_metadata(p) {
                    Ok(_) => Err(()), // Broken symlink is not treated as gone.
                    Err(e2)
                        if matches!(e2.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) =>
                    {
                        Ok(None)
                    }
                    Err(_) => Err(()),
                }
            }
            Err(_) => Err(()),
        }
    };

    let target = Path::new(folder);
    match probe(target) {
        Ok(Some(meta)) => return !meta.is_dir(),
        Err(()) => return false,
        Ok(None) => {}
    }

    let mut above = target.to_path_buf();
    let found_meta = loop {
        let Some(parent) = above.parent() else {
            return false;
        };
        if parent == above {
            return false;
        }
        above = parent.to_path_buf();
        match probe(&above) {
            Ok(Some(meta)) => break meta,
            Ok(None) => continue,
            Err(()) => return false,
        }
    };

    if !found_meta.is_dir() {
        return true;
    }
    if fs::read_dir(&above).is_err() {
        return false;
    }
    if HOST_IS_WINDOWS {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if above == Path::new("/") {
            return false;
        }
        if let Some(above_str) = above.to_str() {
            if let Some(rest) = folder.strip_prefix("/Users/")
                && let Some((user, tail)) = rest.split_once('/')
                && tail.starts_with("Library/CloudStorage/")
                && above_str == format!("/Users/{user}/Library/CloudStorage")
            {
                return false;
            }
            let mount_prefixes = ["/Volumes", "/mnt", "/media", "/run/media", "/net"];
            for prefix in mount_prefixes {
                if folder.starts_with(&format!("{prefix}/")) {
                    return match probe(Path::new(prefix)) {
                        Ok(Some(root)) => root.dev() != found_meta.dev(),
                        _ => false,
                    };
                }
            }
            if let Some(rest) = folder.strip_prefix("/run/user/")
                && let Some((uid, tail)) = rest.split_once('/')
                && uid.bytes().all(|b| b.is_ascii_digit())
                && tail.starts_with("gvfs/")
            {
                let mount_root = format!("/run/user/{uid}/gvfs");
                return match probe(Path::new(&mount_root)) {
                    Ok(Some(root)) => root.dev() != found_meta.dev(),
                    _ => false,
                };
            }
        }
        true
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn canonical_best_effort(path_str: &str) -> String {
    repositories::canonicalize_existing_dir(path_str)
        .unwrap_or_else(|| normalize_preserving_case(path_str, HOST_IS_WINDOWS))
}

fn is_restricted_target(profile: &Path, target: &str) -> ResultOf<bool> {
    let settings = load_scratch_settings(profile)?;
    if !settings.session_subdirs
        && settings.custom_root.is_some_and(|root| {
            resolve_root_variants(Path::new(&root), HOST_IS_WINDOWS).contains(&key(target))
        })
    {
        return Ok(true);
    }
    if resolve_root_variants(&profile.join("bots"), HOST_IS_WINDOWS)
        .iter()
        .any(|root| is_in_bots_root(target, root, HOST_IS_WINDOWS))
    {
        return Ok(true);
    }
    Ok(false)
}

fn move_refusal(from: &str, to: &str, records: &[ProjectRecord]) -> (String, Option<Value>) {
    let Some(target) = repositories::canonicalize_existing_dir(to) else {
        return (to.to_owned(), Some(json!({"reason": "missing"})));
    };
    let source = canonical_best_effort(from);
    let target_key = key(&target);
    let source_key = key(&source);
    if target_key == source_key {
        return (target, Some(json!({"reason": "same"})));
    }
    if is_inside(&target, &source, HOST_IS_WINDOWS) {
        return (target, Some(json!({"reason": "inside"})));
    }
    if is_inside(&source, &target, HOST_IS_WINDOWS) {
        return (target, Some(json!({"reason": "contains"})));
    }

    let mv = PathMove {
        from: from.to_owned(),
        to: target.clone(),
        is_windows: HOST_IS_WINDOWS,
    };
    let mut staying: HashMap<String, &str> = HashMap::new();
    let mut landing: Vec<String> = Vec::new();
    let mut extras: HashMap<String, &str> = HashMap::new();

    for project in records {
        let next = move_path(&project.path, &mv);
        let is_self = key(&project.path) == key(from);
        if let Some(moved) = next {
            landing.push(moved);
        } else {
            staying.insert(key(&canonical_best_effort(&project.path)), &project.name);
        }
        for folder in &project.folders {
            if move_path(folder, &mv).is_some() {
                continue;
            }
            let fkey = key(&canonical_best_effort(folder));
            if fkey == target_key && (is_self || folder_gone(&project.path)) {
                continue;
            }
            extras.insert(fkey, &project.name);
        }
    }

    for folder in landing {
        let lkey = key(&canonical_best_effort(&folder));
        if let Some(name) = staying.get(&lkey) {
            return (target, Some(json!({"reason": "project", "name": name})));
        }
        if let Some(name) = extras.get(&lkey) {
            return (target, Some(json!({"reason": "extra", "name": name})));
        }
    }

    (target, None)
}

fn free_disk_bytes(folder: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let mut wide: Vec<u16> = folder.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut avail: u64 = 0;
        // SAFETY: `wide` is NUL-terminated UTF-16 and `avail` is valid stack storage.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut avail,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(avail)
    }
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(folder.as_os_str().as_bytes()).ok()?;
        // SAFETY: `stat` is zero-initialized POD and `c_path` is a valid NUL-terminated path.
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
        if rc != 0 {
            return None;
        }
        let unit = if stat.f_frsize != 0 {
            stat.f_frsize as u64
        } else {
            stat.f_bsize as u64
        };
        Some((stat.f_bavail as u64).saturating_mul(unit))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = folder;
        None
    }
}

fn project_memory_dir_name(project_path: &str) -> String {
    let k = key(project_path);
    let digest = Sha256::digest(k.as_bytes());
    let mut hex = String::with_capacity(12);
    for byte in &digest[..6] {
        hex.push_str(&format!("{byte:02x}"));
    }
    let raw_base = name(project_path);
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

fn is_memory_index_file(file_name: &str) -> bool {
    file_name.eq_ignore_ascii_case("MEMORY.md")
}

fn is_state_move_json(file_name: &str) -> bool {
    file_name.ends_with(".json")
        && !LEFT_STATE_FILES.contains(&file_name)
        && !file_name.contains(".corrupt-")
        && !file_name.starts_with("project-move")
}

fn sorted_dir_names(dir: &Path) -> ResultOf<Vec<String>> {
    match fs::read_dir(dir) {
        Ok(entries) => {
            let mut names = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|_| FAILED)?;
                let name = entry.file_name().into_string().map_err(|_| FAILED)?;
                names.push(name);
            }
            names.sort();
            Ok(names)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(_) => Err(FAILED),
    }
}

fn collect_move_json_files(profile: &Path) -> ResultOf<Vec<(PathBuf, String)>> {
    let mut files = Vec::new();
    if let Some((state_dir, state_meta)) = probe_rel_entry(profile, &["state"])? {
        if !state_meta.is_dir() {
            return Err("host_start_failed");
        }
        for name in sorted_dir_names(&state_dir)? {
            if !is_state_move_json(&name) {
                continue;
            }
            let Some((path, meta)) = probe_rel_entry(profile, &["state", &name])? else {
                continue;
            };
            if meta.is_file() {
                files.push((path, name));
            }
        }
    }
    if let Some((bots_dir, bots_meta)) = probe_rel_entry(profile, &["bots"])?
        && bots_meta.is_dir()
    {
        for bot in sorted_dir_names(&bots_dir)? {
            let Some((bot_dir, bot_meta)) = probe_rel_entry(profile, &["bots", &bot])? else {
                continue;
            };
            if !bot_meta.is_dir() {
                continue;
            }
            for name in sorted_dir_names(&bot_dir)? {
                if !name.ends_with(".json") || name.contains(".corrupt-") {
                    continue;
                }
                let Some((path, meta)) = probe_rel_entry(profile, &["bots", &bot, &name])? else {
                    continue;
                };
                if meta.is_file() {
                    files.push((path, name));
                }
            }
        }
    }
    if let Some((path, meta)) = probe_rel_entry(profile, &["memory", "settings.json"])?
        && meta.is_file()
    {
        files.push((path, "settings.json".to_owned()));
    }
    if let Some((undo_dir, undo_meta)) = probe_rel_entry(profile, &["memory", "undo"])?
        && undo_meta.is_dir()
    {
        for name in sorted_dir_names(&undo_dir)? {
            if !name.ends_with(".json") {
                continue;
            }
            let Some((path, meta)) = probe_rel_entry(profile, &["memory", "undo", &name])? else {
                continue;
            };
            if meta.is_file() {
                files.push((path, name));
            }
        }
    }
    Ok(files)
}

struct MemoryFolder {
    dir: PathBuf,
    dir_name: String,
    project: String,
}

fn find_memory_folders(profile: &Path, mv: &PathMove) -> ResultOf<Vec<MemoryFolder>> {
    let Some((root, root_meta)) = probe_rel_entry(profile, &["memory", "projects"])? else {
        return Ok(Vec::new());
    };
    if !root_meta.is_dir() {
        return Err("host_start_failed");
    }
    let from_dir_name = project_memory_dir_name(&mv.from);
    let mut out = Vec::new();
    for dir_name in sorted_dir_names(&root)? {
        let Some((dir, meta)) = probe_rel_entry(profile, &["memory", "projects", &dir_name])?
        else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let known = read_safe_json(
            profile,
            &["memory", "projects", &dir_name, "project.json"],
            MAX_AUX_JSON_BYTES,
        )?
        .and_then(|v| v.get("path").and_then(Value::as_str).map(str::to_owned));
        let project = match known {
            Some(p) => Some(p),
            None if dir_name == from_dir_name => Some(mv.from.clone()),
            None => None,
        };
        if let Some(proj) = project
            && move_path(&proj, mv).is_some()
        {
            out.push(MemoryFolder {
                dir,
                dir_name,
                project: proj,
            });
        }
    }
    Ok(out)
}

// -----------------------------------------------------------------------------
// SQLite move inspection and in-transaction row rewriting
// -----------------------------------------------------------------------------

const DB_NAMES: &[&str] = &["threads.db", "usage.db", "bots.db"];

fn db_path_columns(db_name: &str) -> &'static [(&'static str, &'static str)] {
    match db_name {
        "threads.db" => &[
            ("artifacts", "project"),
            ("workflow_tasks", "project_path"),
            ("autofix_watches", "project_path"),
        ],
        "usage.db" => &[("usage", "project"), ("totals", "project")],
        _ => &[],
    }
}

fn db_merged_columns(db_name: &str) -> &'static [(&'static str, &'static str)] {
    match db_name {
        "usage.db" => &[("buckets", "project")],
        _ => &[],
    }
}

fn db_record_columns(db_name: &str) -> &'static [(&'static str, &'static str, &'static str)] {
    match db_name {
        "threads.db" => &[
            ("threads", "session_id", "session_json"),
            ("workflow_tasks", "task_id", "json"),
        ],
        "bots.db" => &[("requests", "id", "json")],
        _ => &[],
    }
}

fn is_safe_sql_ident(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn table_columns(conn: &Connection, table: &str) -> ResultOf<Vec<(String, i64)>> {
    if !is_safe_sql_ident(table) {
        return Err(FAILED);
    }
    let mut stmt = conn
        .prepare("SELECT name, pk FROM pragma_table_info(?1)")
        .map_err(|_| FAILED)?;
    let mut rows = stmt.query(params![table]).map_err(|_| FAILED)?;
    let mut cols = Vec::new();
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        let col_name: String = row.get(0).map_err(|_| FAILED)?;
        let pk: i64 = row.get(1).map_err(|_| FAILED)?;
        cols.push((col_name, pk));
    }
    Ok(cols)
}

fn has_column(conn: &Connection, table: &str, col: &str) -> ResultOf<bool> {
    Ok(table_columns(conn, table)?
        .iter()
        .any(|(name, _)| name == col))
}

fn collect_db_path_moves(
    conn: &Connection,
    columns: &[(&str, &str)],
    mv: &PathMove,
) -> ResultOf<HashMap<String, String>> {
    let mut out = HashMap::new();
    for &(table, col) in columns {
        if !has_column(conn, table, col)? {
            continue;
        }
        let sql = format!("SELECT DISTINCT {col} FROM {table}");
        let mut stmt = conn.prepare(&sql).map_err(|_| FAILED)?;
        let mut rows = stmt.query([]).map_err(|_| FAILED)?;
        while let Some(row) = rows.next().map_err(|_| FAILED)? {
            let Ok(val) = row.get::<_, String>(0) else {
                continue;
            };
            if out.contains_key(&val) {
                continue;
            }
            if let Some(to) = move_path(&val, mv)
                && to != val
            {
                out.insert(val, to);
            }
        }
    }
    Ok(out)
}

fn count_rows_that_move(
    conn: &Connection,
    table: &str,
    col: &str,
    sum_col: Option<&str>,
    mv: &PathMove,
) -> ResultOf<u64> {
    if !has_column(conn, table, col)? {
        return Ok(0);
    }
    let moves = collect_db_path_moves(conn, &[(table, col)], mv)?;
    if moves.is_empty() {
        return Ok(0);
    }
    let agg = match sum_col {
        Some(c) => format!("TOTAL({c})"),
        None => "COUNT(*)".to_owned(),
    };
    let sql = format!("SELECT {agg} FROM {table} WHERE {col} = ?1");
    let mut stmt = conn.prepare(&sql).map_err(|_| FAILED)?;
    let mut total = 0u64;
    for was in moves.keys() {
        let count: f64 = stmt
            .query_row(params![was], |r| r.get(0))
            .map_err(|_| FAILED)?;
        if count.is_finite() && count > 0.0 {
            total = total.saturating_add(count as u64);
        }
    }
    Ok(total)
}

fn estimate_db_bytes(conn: &Connection, db_name: &str, mv: &PathMove) -> ResultOf<u64> {
    let page_size: u64 = conn
        .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
        .map(|n| if n > 0 { n as u64 } else { 4096 })
        .unwrap_or(4096);
    let mut rows: u64 = 0;
    let mut bytes: u64 = 0;
    for &(table, col) in db_path_columns(db_name)
        .iter()
        .chain(db_merged_columns(db_name).iter())
    {
        if table == "usage" && has_column(conn, "buckets", "project")? {
            rows = rows.saturating_add(count_rows_that_move(
                conn,
                "buckets",
                "project",
                Some("rows"),
                mv,
            )?);
        } else {
            rows = rows.saturating_add(count_rows_that_move(conn, table, col, None, mv)?);
        }
    }
    for &(table, _, col) in db_record_columns(db_name) {
        if !has_column(conn, table, col)? {
            continue;
        }
        let sql = format!("SELECT COUNT(*), TOTAL(octet_length({col})) FROM {table}");
        let (n, sz): (i64, f64) = conn
            .query_row(&sql, [], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|_| FAILED)?;
        if n > 0 {
            rows = rows.saturating_add(n as u64);
        }
        if sz.is_finite() && sz > 0.0 {
            bytes = bytes.saturating_add(sz as u64);
        }
    }
    Ok(rows
        .saturating_mul(PAGES_PER_ROW)
        .saturating_mul(page_size)
        .saturating_add(bytes))
}

fn open_state_db_ro(profile: &Path, db_name: &str) -> ResultOf<Option<(PathBuf, Connection)>> {
    let Some((db_path, meta)) = probe_rel_entry(profile, &["state", db_name])? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("host_start_failed");
    }
    let conn = open_db_readonly(&db_path)?;
    conn.busy_timeout(Duration::from_millis(2_000))
        .map_err(|_| FAILED)?;
    Ok(Some((db_path, conn)))
}

fn open_state_db_rw(profile: &Path, db_name: &str) -> ResultOf<Option<Connection>> {
    let Some((db_path, meta)) = probe_rel_entry(profile, &["state", db_name])? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("host_start_failed");
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let side_name = format!("{db_name}{suffix}");
        if let Some((_, side_meta)) = probe_rel_entry(profile, &["state", &side_name])? {
            if !side_meta.is_file() {
                return Err("host_start_failed");
            }
            if suffix == "-journal" && side_meta.len() > 0 {
                return Err("host_start_failed");
            }
        }
    }
    let _guard = open_safe_regular_file(&db_path, &meta)?;
    drop(_guard);
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| FAILED)?;
    conn.busy_timeout(Duration::from_millis(DB_BUSY_MS))
        .map_err(|_| FAILED)?;
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA trusted_schema = OFF;")
        .map_err(|_| FAILED)?;
    Ok(Some(conn))
}

fn missing_space(profile: &Path, mv: &PathMove) -> ResultOf<u64> {
    let mut needed = SPARE_BYTES;
    for (file_path, _) in collect_move_json_files(profile)? {
        if let Ok(meta) = fs::symlink_metadata(&file_path) {
            needed = needed.saturating_add(meta.len().saturating_mul(2));
        }
    }
    for folder in find_memory_folders(profile, mv)? {
        for name in sorted_dir_names(&folder.dir)? {
            if let Ok(meta) = fs::symlink_metadata(folder.dir.join(&name)) {
                needed = needed.saturating_add(meta.len().saturating_mul(2));
            }
        }
    }
    for &db_name in DB_NAMES {
        if let Some((db_path, conn)) = open_state_db_ro(profile, db_name)? {
            let db_size = fs::symlink_metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            let est = estimate_db_bytes(&conn, db_name, mv)?;
            needed = needed.saturating_add(est.min(db_size).saturating_mul(2));
            let wal_name = format!("{db_name}-wal");
            if let Some((_, wal_meta)) = probe_rel_entry(profile, &["state", &wal_name])? {
                needed = needed.saturating_add(wal_meta.len());
            }
        }
    }
    let Some(avail) = free_disk_bytes(profile) else {
        return Ok(0);
    };
    Ok(needed.saturating_sub(avail))
}

fn count_move(profile: &Path, mv: &PathMove) -> ResultOf<Value> {
    let moves_str = |val: Option<&Value>| -> bool {
        val.and_then(Value::as_str)
            .is_some_and(|s| move_path(s, mv).is_some())
    };

    let projects_file = Index::projects(profile)?;
    let moving_projects: Vec<&Value> = projects_file.value["projects"]
        .as_array()
        .map(|arr| arr.iter().filter(|p| moves_str(p.get("path"))).collect())
        .unwrap_or_default();

    let sessions_file = Index::sessions(profile)?;
    let moving_sessions: Vec<&Value> = sessions_file.value["sessions"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|s| moves_str(s.get("projectPath")) || moves_str(s.get("projectOwner")))
                .collect()
        })
        .unwrap_or_default();

    let routines_count =
        match read_safe_json(profile, &["state", "routines.json"], MAX_AUX_JSON_BYTES)? {
            Some(raw) => raw
                .get("routines")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter(|r| move_json(r, mv).is_some()).count())
                .unwrap_or(0),
            None => 0,
        };

    let mut bots_count = 0usize;
    if let Some((bots_dir, bots_meta)) = probe_rel_entry(profile, &["bots"])?
        && bots_meta.is_dir()
    {
        for bot in sorted_dir_names(&bots_dir)? {
            if let Ok(Some(bot_val)) =
                read_safe_json(profile, &["bots", &bot, "bot.json"], MAX_AUX_JSON_BYTES)
                && move_json(&bot_val, mv).is_some()
            {
                bots_count += 1;
            }
        }
    }

    let mut memories_count = 0usize;
    for folder in find_memory_folders(profile, mv)? {
        for name in sorted_dir_names(&folder.dir)? {
            if name.ends_with(".md") && !is_memory_index_file(&name) {
                memories_count += 1;
            }
        }
    }

    let (artifacts_count, tasks_count, autofix_count) =
        if let Some((_, conn)) = open_state_db_ro(profile, "threads.db")? {
            (
                count_rows_that_move(&conn, "artifacts", "project", None, mv)?,
                count_rows_that_move(&conn, "workflow_tasks", "project_path", None, mv)?,
                count_rows_that_move(&conn, "autofix_watches", "project_path", None, mv)?,
            )
        } else {
            (0, 0, 0)
        };

    let mut worktrees = Vec::new();
    let mut agent_ids: Vec<String> = Vec::new();
    let mut seen_agents = HashSet::new();
    let mut archived_sessions = 0usize;
    for session in &moving_sessions {
        if session
            .get("archivedAt")
            .and_then(Value::as_f64)
            .is_some_and(f64::is_finite)
        {
            archived_sessions += 1;
        }
        if worktrees.len() < MAX_FOLDER_CHANGE_WORKTREES
            && let Some(wt) = session.get("worktree").and_then(Value::as_object)
            && wt.get("removed").is_none_or(Value::is_null)
            && let Some(wt_path) = wt.get("path").and_then(Value::as_str)
            && is_absolute_path(wt_path, HOST_IS_WINDOWS)
            && let Some(sid) = session.get("id").and_then(Value::as_str)
        {
            worktrees.push(json!({"sessionId": sid, "path": wt_path}));
        }
        if let Some(aid) = session.get("agentId").and_then(Value::as_str)
            && seen_agents.insert(aid.to_owned())
        {
            agent_ids.push(aid.to_owned());
        }
    }
    agent_ids.sort();
    let map_agent_name = |id: &str| -> String {
        find_harness(harness_of(id))
            .map(|spec| spec.name.to_owned())
            .unwrap_or_else(|| id.to_owned())
    };
    let agents: Vec<String> = agent_ids
        .iter()
        .take(MAX_FOLDER_CHANGE_AGENTS)
        .map(|id| map_agent_name(id))
        .collect();
    let agents_unsure: Vec<String> = agent_ids
        .iter()
        .filter(|id| !RESUMES_FROM_ANY_FOLDER.contains(&harness_of(id)))
        .take(MAX_FOLDER_CHANGE_AGENTS)
        .map(|id| map_agent_name(id))
        .collect();

    let scripts: usize = moving_projects
        .iter()
        .map(|p| {
            p.get("scripts")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        })
        .sum();
    let from_key = path_key(&mv.from, mv.is_windows);
    let projects_inside = moving_projects
        .iter()
        .filter(|p| {
            p.get("path")
                .and_then(Value::as_str)
                .is_some_and(|path| path_key(path, mv.is_windows) != from_key)
        })
        .count();

    Ok(json!({
        "sessions": moving_sessions.len(),
        "archivedSessions": archived_sessions,
        "routines": routines_count,
        "bots": bots_count,
        "scripts": scripts,
        "memories": memories_count,
        "artifacts": artifacts_count,
        "tasks": tasks_count,
        "autofix": autofix_count,
        "projectsInside": projects_inside,
        "worktrees": worktrees,
        "agents": agents,
        "agentsUnsure": agents_unsure,
    }))
}

fn resolve_source(data: &Value, records: &[ProjectRecord], handles: &Handles) -> ResultOf<String> {
    let has_handle = data.get("handle").is_some();
    let has_path = data.get("path").is_some();
    if has_handle == has_path {
        return Err(INVALID);
    }
    if has_handle {
        let index = authorize_project(handles, records, &data["handle"])?;
        return Ok(records[index].path.clone());
    }
    let raw_path = text(&data["path"], MAX_FOLDER_CHANGE_PATH_UTF16)?;
    if !is_absolute_path(raw_path, HOST_IS_WINDOWS) {
        return Err(INVALID);
    }
    let candidate_key = key(raw_path);
    let authorized_path = handles
        .iter()
        .find(|(p, _)| key(p) == candidate_key)
        .map(|(p, _)| p.as_str())
        .ok_or("project_unavailable")?;
    let index = active(records, authorized_path)?;
    Ok(records[index].path.clone())
}

fn validate_target_path(value: &Value) -> ResultOf<&str> {
    let raw = text(value, MAX_FOLDER_CHANGE_PATH_UTF16)?;
    if !is_absolute_path(raw, HOST_IS_WINDOWS) {
        return Err(INVALID);
    }
    if raw.starts_with(r"\\") || raw.starts_with("//") {
        return Err(RESTRICTED);
    }
    Ok(raw)
}

fn evaluate_folder_move(
    profile: &Path,
    from: &str,
    to_raw: &str,
    records: &[ProjectRecord],
    need_counts: bool,
) -> ResultOf<(String, Option<Value>, Option<Value>)> {
    let (target, refusal) = move_refusal(from, to_raw, records);
    if refusal.is_some() {
        return Ok((target, refusal, None));
    }
    if is_restricted_target(profile, &target)? {
        return Ok((target, Some(json!({"reason": "restricted"})), None));
    }
    let mv = PathMove {
        from: from.to_owned(),
        to: target.clone(),
        is_windows: HOST_IS_WINDOWS,
    };
    let short = missing_space(profile, &mv)?;
    if short > 0 {
        return Ok((
            target,
            Some(json!({"reason": "space", "missing": short})),
            None,
        ));
    }
    let counts = if need_counts {
        Some(count_move(profile, &mv)?)
    } else {
        None
    };
    Ok((target, None, counts))
}

pub(super) fn check(
    profile: &Path,
    data: &Value,
    records: &[ProjectRecord],
    handles: &Handles,
) -> ResultOf<Value> {
    fields(data, &["handle", "path", "to"])?;
    let from = resolve_source(data, records, handles)?;
    let to_raw = validate_target_path(&data["to"])?;
    check_host_pending_state(profile)?;
    let (to, refusal, counts) = evaluate_folder_move(profile, &from, to_raw, records, true)?;
    Ok(json!({
        "action": "checkFolder",
        "path": from,
        "to": to,
        "refusal": refusal,
        "counts": counts,
    }))
}

// -----------------------------------------------------------------------------
// Durable native folder change execution (`changeFolder`)
// -----------------------------------------------------------------------------

fn apply_db_move(conn: &Connection, db_name: &str, move_id: &str, mv: &PathMove) -> ResultOf<()> {
    let updated: Vec<(&str, &str)> = db_path_columns(db_name)
        .iter()
        .copied()
        .filter(|&(t, c)| has_column(conn, t, c).unwrap_or(false))
        .collect();
    let merged: Vec<(&str, &str)> = db_merged_columns(db_name)
        .iter()
        .copied()
        .filter(|&(t, c)| has_column(conn, t, c).unwrap_or(false))
        .collect();
    let all_cols: Vec<(&str, &str)> = updated.iter().chain(merged.iter()).copied().collect();
    let moves = collect_db_path_moves(conn, &all_cols, mv)?;

    if !moves.is_empty() {
        conn.execute_batch(
            "CREATE TEMP TABLE path_moves (was TEXT PRIMARY KEY, now TEXT NOT NULL) WITHOUT ROWID",
        )
        .map_err(|_| FAILED)?;
        {
            let mut ins = conn
                .prepare("INSERT INTO temp.path_moves (was, now) VALUES (?1, ?2)")
                .map_err(|_| FAILED)?;
            for (was, now) in &moves {
                ins.execute(params![was, now]).map_err(|_| FAILED)?;
            }
        }
        for &(table, col) in &updated {
            let sql = format!(
                "UPDATE {table} SET {col} = (SELECT now FROM temp.path_moves WHERE was = {table}.{col}) \
                 WHERE {col} IN (SELECT was FROM temp.path_moves)"
            );
            conn.execute_batch(&sql).map_err(|_| FAILED)?;
        }
        for &(table, col) in &merged {
            let info = table_columns(conn, table)?;
            if info.iter().any(|(n, _)| !is_safe_sql_ident(n)) {
                return Err(FAILED);
            }
            let all_names: Vec<&str> = info.iter().map(|(n, _)| n.as_str()).collect();
            let pk_names: Vec<&str> = info
                .iter()
                .filter(|(_, pk)| *pk > 0)
                .map(|(n, _)| n.as_str())
                .collect();
            let sum_names: Vec<&str> = info
                .iter()
                .filter(|(_, pk)| *pk == 0)
                .map(|(n, _)| n.as_str())
                .collect();
            if pk_names.is_empty() {
                return Err(FAILED);
            }
            let select_cols = all_names
                .iter()
                .map(|&c| {
                    if c == col {
                        format!("now AS {col}")
                    } else {
                        c.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            let all_joined = all_names.join(", ");
            let pk_joined = pk_names.join(", ");
            let conflict_clause = if sum_names.is_empty() {
                format!("ON CONFLICT ({pk_joined}) DO NOTHING")
            } else {
                let updates = sum_names
                    .iter()
                    .map(|c| format!("{c} = {c} + excluded.{c}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("ON CONFLICT ({pk_joined}) DO UPDATE SET {updates}")
            };
            let sql = format!(
                "CREATE TEMP TABLE merged_rows AS \
                 SELECT {select_cols} FROM {table} JOIN temp.path_moves ON was = {col}; \
                 DELETE FROM {table} WHERE {col} IN (SELECT was FROM temp.path_moves); \
                 INSERT INTO {table} ({all_joined}) SELECT {all_joined} FROM temp.merged_rows WHERE true {conflict_clause}; \
                 DROP TABLE temp.merged_rows;"
            );
            conn.execute_batch(&sql).map_err(|_| FAILED)?;
        }
        conn.execute_batch("DROP TABLE temp.path_moves")
            .map_err(|_| FAILED)?;
    }

    for &(table, key_col, json_col) in db_record_columns(db_name) {
        if !has_column(conn, table, json_col)? || !has_column(conn, table, key_col)? {
            continue;
        }
        let select_sql = format!("SELECT {key_col}, {json_col} FROM {table}");
        let mut updates: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = conn.prepare(&select_sql).map_err(|_| FAILED)?;
            let mut rows = stmt.query([]).map_err(|_| FAILED)?;
            while let Some(row) = rows.next().map_err(|_| FAILED)? {
                let Ok(id) = row.get::<_, String>(0) else {
                    continue;
                };
                let Ok(raw_json) = row.get::<_, String>(1) else {
                    continue;
                };
                let Ok(parsed) = serde_json::from_str::<Value>(&raw_json) else {
                    continue;
                };
                if let Some(moved) = move_json(&parsed, mv) {
                    let encoded = serde_json::to_string(&moved).map_err(|_| FAILED)?;
                    updates.push((id, encoded));
                }
            }
        }
        if !updates.is_empty() {
            let update_sql = format!("UPDATE {table} SET {json_col} = ?1 WHERE {key_col} = ?2");
            let mut stmt = conn.prepare(&update_sql).map_err(|_| FAILED)?;
            for (id, encoded) in updates {
                stmt.execute(params![encoded, id]).map_err(|_| FAILED)?;
            }
        }
    }

    conn.execute_batch("CREATE TABLE IF NOT EXISTS project_moves (id TEXT PRIMARY KEY NOT NULL)")
        .map_err(|_| FAILED)?;
    conn.execute(
        "INSERT INTO project_moves (id) VALUES (?1)",
        params![move_id],
    )
    .map_err(|_| FAILED)?;
    Ok(())
}

fn read_json_file_bounded(path: &Path, limit: usize) -> ResultOf<(Value, bool)> {
    let meta = fs::symlink_metadata(path).map_err(|_| FAILED)?;
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > limit as u64 {
        return Err(FAILED);
    }
    let file = open_safe_regular_file(path, &meta)?;
    let mut text = String::with_capacity(meta.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| FAILED)?;
    if text.len() > limit {
        return Err(FAILED);
    }
    let pretty = text.trim_start().starts_with("{\n") || text.trim_start().starts_with("{\r\n");
    let value: Value = serde_json::from_str(&text).map_err(|_| FAILED)?;
    Ok((value, pretty))
}

fn serialize_json_like(value: &Value, pretty: bool) -> ResultOf<Vec<u8>> {
    let mut bytes = if pretty {
        serde_json::to_vec_pretty(value).map_err(|_| FAILED)?
    } else {
        serde_json::to_vec(value).map_err(|_| FAILED)?
    };
    bytes.push(b'\n');
    Ok(bytes)
}

struct PreparedMemoryMove {
    source_dir: PathBuf,
    target_dir: PathBuf,
    project_json: Option<Vec<u8>>,
    index_name: Option<String>,
    index_text: Option<String>,
}

fn prepare_memory_moves(profile: &Path, mv: &PathMove) -> ResultOf<Vec<PreparedMemoryMove>> {
    let folders = find_memory_folders(profile, mv)?;
    if folders.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen_targets = HashSet::new();
    let mut prepared = Vec::new();
    for folder in folders {
        let Some(moved_project) = move_path(&folder.project, mv) else {
            continue;
        };
        let target_name = project_memory_dir_name(&moved_project);
        if key(&target_name) == key(&folder.dir_name) {
            continue;
        }
        // Refuse colliding or multi-source memory merges to avoid clobbering target files.
        if !seen_targets.insert(key(&target_name)) {
            return Err("conflict");
        }
        if probe_rel_entry(profile, &["memory", "projects", &target_name])?.is_some() {
            return Err("conflict");
        }
        let target_dir = profile.join("memory").join("projects").join(&target_name);
        let mut project_json = None;
        let mut index_name = None;
        let mut index_text = None;
        for name_in_dir in sorted_dir_names(&folder.dir)? {
            let entry_path = folder.dir.join(&name_in_dir);
            let meta = fs::symlink_metadata(&entry_path).map_err(|_| FAILED)?;
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(FAILED);
            }
            if name_in_dir == "project.json" {
                let (val, pretty) = read_json_file_bounded(&entry_path, MAX_AUX_JSON_BYTES)?;
                let updated = move_json(&val, mv).unwrap_or(val);
                project_json = Some(serialize_json_like(&updated, pretty)?);
            } else if is_memory_index_file(&name_in_dir) {
                let file = open_safe_regular_file(&entry_path, &meta)?;
                let mut text = String::new();
                file.take(MAX_AUX_JSON_BYTES as u64 + 1)
                    .read_to_string(&mut text)
                    .map_err(|_| FAILED)?;
                if text.len() > MAX_AUX_JSON_BYTES {
                    return Err(FAILED);
                }
                let head = format!("# Project memory: {}", name(&folder.project));
                let updated = if let Some(rest) = text.strip_prefix(&head)
                    && (rest.starts_with('\n') || rest.starts_with("\r\n"))
                {
                    format!("# Project memory: {}{rest}", name(&moved_project))
                } else {
                    text
                };
                index_name = Some(name_in_dir);
                index_text = Some(updated);
            }
        }
        prepared.push(PreparedMemoryMove {
            source_dir: folder.dir,
            target_dir,
            project_json,
            index_name,
            index_text,
        });
    }
    Ok(prepared)
}

pub(super) fn change(
    manager: &mut Management,
    profile: &Path,
    data: &Value,
    store: &Index<'_>,
    records: &[ProjectRecord],
    handles: &Handles,
    now: u64,
) -> ResultOf<(Value, Vec<Value>)> {
    fields(data, &["handle", "path", "to"])?;
    let from = resolve_source(data, records, handles)?;
    let to_raw = validate_target_path(&data["to"])?;
    check_host_pending_state(profile)?;

    let (target, refusal, _) = evaluate_folder_move(profile, &from, to_raw, records, false)?;
    if let Some(refusal) = refusal {
        return Ok((
            json!({
                "action": "changeFolder",
                "refused": true,
                "refusal": refusal,
                "to": target,
                "change": Value::Null,
                "renewing": false,
                "slowStart": false,
                "stuck": Value::Null,
            }),
            Vec::new(),
        ));
    }

    let move_id = random_uuid_v4()?;
    let mv = PathMove {
        from: from.clone(),
        to: target.clone(),
        is_windows: HOST_IS_WINDOWS,
    };
    let sessions_original = index_bytes(profile, "sessions.json", MAX_SESSIONS_JSON_BYTES)?;

    // 1. Read and prepare state/project-moves.json before any disk mutation.
    let mut moves_list = match read_safe_json(
        profile,
        &["state", "project-moves.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        Some(raw) => {
            let obj = require_object(&raw)?;
            require_version(obj, 1)?;
            obj.get("moves")
                .and_then(Value::as_array)
                .ok_or(FAILED)?
                .clone()
        }
        None => Vec::new(),
    };
    moves_list.push(json!({
        "id": move_id,
        "from": from,
        "to": target,
        "at": now,
    }));
    let moves_bytes = serialize_json_like(&json!({"version": 1, "moves": moves_list}), false)?;

    // 2. Prepare all modified state, bot, and memory JSON files in memory.
    let mut planned_writes: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    planned_writes.push((
        profile.join("state").join("project-moves.json"),
        moves_bytes,
    ));

    for (file_path, file_name) in collect_move_json_files(profile)? {
        let limit = if file_name == "sessions.json" {
            MAX_SESSIONS_JSON_BYTES
        } else {
            MAX_PROJECTS_JSON_BYTES
        };
        let (value, pretty) = read_json_file_bounded(&file_path, limit)?;
        if let Some(updated) = moved_file(&file_name, &value, &mv) {
            let bytes = serialize_json_like(&updated, pretty)?;
            planned_writes.push((file_path, bytes));
        }
    }

    // 3. Prepare settings.json marketplace + projectMoves update if settings.json exists.
    if let Some((settings_path, settings_meta)) = probe_rel_entry(profile, &["settings.json"])? {
        if !settings_meta.is_file() {
            return Err("host_start_failed");
        }
        let (settings_val, pretty) =
            read_json_file_bounded(&settings_path, MAX_SETTINGS_JSON_BYTES)?;
        if let Some(updated) = marketplace_after(&settings_val, &move_id, &mv)? {
            let bytes = serialize_json_like(&updated, pretty)?;
            planned_writes.push((settings_path, bytes));
        }
    }

    // 4. Prepare non-colliding memory project folder moves (colliding merges return conflict).
    let memory_moves = prepare_memory_moves(profile, &mv)?;

    // 5. Prepare state/project-move-result.json.
    let result_bytes = serialize_json_like(
        &json!({
            "id": move_id,
            "from": from,
            "to": target,
            "at": now,
            "ok": true,
        }),
        false,
    )?;
    planned_writes.push((
        profile.join("state").join("project-move-result.json"),
        result_bytes,
    ));

    // 6. Open and prepare SQLite transactions (BEGIN IMMEDIATE) without committing yet.
    //    Any lock contention or error here rolls back cleanly with zero mutations.
    let mut open_dbs: Vec<Connection> = Vec::new();
    for &db_name in DB_NAMES {
        if let Some(conn) = open_state_db_rw(profile, db_name)? {
            conn.execute_batch("BEGIN IMMEDIATE").map_err(|_| FAILED)?;
            if let Err(e) = apply_db_move(&conn, db_name, &move_id, &mv) {
                let _ = conn.execute_batch("ROLLBACK");
                for prev in open_dbs {
                    let _ = prev.execute_batch("ROLLBACK");
                }
                return Err(e);
            }
            open_dbs.push(conn);
        }
    }

    // 7. Optimistic concurrency check on projects.json and sessions.json before staging.
    if index_bytes(profile, "projects.json", MAX_PROJECTS_JSON_BYTES)? != store.original
        || index_bytes(profile, "sessions.json", MAX_SESSIONS_JSON_BYTES)? != sessions_original
    {
        for conn in open_dbs {
            let _ = conn.execute_batch("ROLLBACK");
        }
        return Err("conflict");
    }

    // 8. Stage and fsync all JSON temp files BEFORE any SQLite commit or file rename.
    let state_dir = profile.join("state");
    if probe_rel_entry(profile, &["state"])?.is_none() {
        fs::create_dir(&state_dir).map_err(|_| FAILED)?;
    }
    let mut staged: Vec<(tempfile::NamedTempFile, PathBuf)> =
        Vec::with_capacity(planned_writes.len());
    for (dest, bytes) in planned_writes {
        let dir = dest.parent().ok_or(FAILED)?;
        let mut tmp = match tempfile::NamedTempFile::new_in(dir) {
            Ok(t) => t,
            Err(_) => {
                for conn in open_dbs {
                    let _ = conn.execute_batch("ROLLBACK");
                }
                return Err(FAILED);
            }
        };
        if tmp
            .write_all(&bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .is_err()
        {
            for conn in open_dbs {
                let _ = conn.execute_batch("ROLLBACK");
            }
            return Err(FAILED);
        }
        staged.push((tmp, dest));
    }

    // 9. Commit point: all errors from here onward are terminal Err(FAILED).
    for conn in open_dbs {
        conn.execute_batch("COMMIT").map_err(|_| FAILED)?;
    }
    for (tmp, dest) in staged {
        tmp.persist(&dest).map_err(|_| FAILED)?;
    }
    for mem in memory_moves {
        fs::rename(&mem.source_dir, &mem.target_dir).map_err(|_| FAILED)?;
        if let Some(bytes) = mem.project_json {
            let mut tmp = tempfile::NamedTempFile::new_in(&mem.target_dir).map_err(|_| FAILED)?;
            tmp.write_all(&bytes)
                .and_then(|_| tmp.as_file().sync_all())
                .map_err(|_| FAILED)?;
            tmp.persist(mem.target_dir.join("project.json"))
                .map_err(|_| FAILED)?;
        }
        if let (Some(idx_name), Some(idx_text)) = (mem.index_name, mem.index_text) {
            let mut tmp = tempfile::NamedTempFile::new_in(&mem.target_dir).map_err(|_| FAILED)?;
            tmp.write_all(idx_text.as_bytes())
                .and_then(|_| tmp.as_file().sync_all())
                .map_err(|_| FAILED)?;
            tmp.persist(mem.target_dir.join(idx_name))
                .map_err(|_| FAILED)?;
        }
    }

    // Rewrite or prune archived project handles whose paths moved.
    let old_archived = std::mem::take(&mut manager.archived_projects);
    for (path, entry) in old_archived {
        let next_path = move_path(&path, &mv).unwrap_or(path);
        manager.archived_projects.insert(next_path, entry);
    }

    let change_state = json!({
        "current": Value::Null,
        "last": {
            "id": move_id,
            "path": from,
            "to": target,
            "ok": true,
        },
    });
    let event = json!({
        "event": "folderChangeChanged",
        "change": change_state,
        "renewing": false,
        "slowStart": false,
        "stuck": Value::Null,
    });
    let reply = json!({
        "action": "changeFolder",
        "change": change_state,
        "renewing": false,
        "slowStart": false,
        "stuck": Value::Null,
    });
    Ok((reply, vec![event]))
}
