//! Safe profile persistence and read-only transcript inspection for local CLI sessions.
//! All filesystem checks refuse symlinks/reparse points and enforce strict size bounds.

use super::*;
use kettu_host_core::desktop::management::turn::edits;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use time::OffsetDateTime;

const MAX_SESSIONS_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_HISTORY_PAGES: usize = 100;
const MIN_HISTORY_USER_BYTES: usize = 2 * 1024;
const OMITTED_MARKER: &str = "[... omitted ...]";
const STEPS_OMITTED_MARKER: &str = "[... earlier steps omitted ...]";

#[derive(Clone, Debug)]
pub(super) struct StoredSession {
    pub id: String,
    pub agent_id: String,
    pub acp_session_id: String,
    pub project_path: String,
    pub project_owner: Option<String>,
    pub worktree_cwd: Option<String>,
    pub worktree_gone: bool,
    pub title: Option<String>,
    pub origin: String,
    pub started_by: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub archived: bool,
    pub held_outside: bool,
    pub error: Option<String>,
    pub queue_len: usize,
    pub permission_count: usize,
    pub config: Option<serde_json::Map<String, Value>>,
}

impl StoredSession {
    pub(super) fn effective_cwd(&self) -> &str {
        self.worktree_cwd.as_deref().unwrap_or(&self.project_path)
    }

    pub(super) fn display_title(&self) -> String {
        self.title
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Untitled session")
            .to_owned()
    }
}

#[derive(Clone, Debug)]
pub(super) struct StoredProject {
    pub path: String,
    pub name: String,
    pub archived: bool,
}

#[derive(Clone, Debug)]
pub(super) struct TurnRecord {
    pub number: u64,
    pub agent_id: String,
    pub user: String,
    pub assistant: String,
    pub reply: Option<String>,
}

#[derive(Default)]
pub(super) struct PersistedHistory {
    pub turns: Vec<TurnRecord>,
    pub mode: Option<NamedValue>,
    pub model: Option<NamedValue>,
    pub effort: Option<NamedValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct NamedValue {
    pub id: String,
    pub name: String,
}

impl NamedValue {
    pub(super) fn to_json(&self) -> Value {
        json!({ "id": self.id, "name": self.name })
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    let root_meta = match fs::symlink_metadata(profile) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("storage_unavailable"),
    };
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return Err("operation_restricted");
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty() || *seg == "." || *seg == ".." || seg.contains(['/', '\\', '\0']) {
            return Err("invalid_path");
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if is_last {
                    return Ok(Some((current, meta)));
                }
                if !meta.is_dir() {
                    return Err("storage_unavailable");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err("storage_unavailable"),
        }
    }
    Ok(None)
}

fn read_safe_json(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("storage_unavailable");
    }
    if meta.len() > max_bytes as u64 {
        return Err("request_failed");
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(&path).map_err(|_| "storage_unavailable")?;
    let opened_meta = file.metadata().map_err(|_| "storage_unavailable")?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err("operation_restricted");
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "storage_unavailable")?;
    if buf.len() > max_bytes {
        return Err("request_failed");
    }
    let parsed: Value = serde_json::from_slice(&buf).map_err(|_| "corrupt_state")?;
    Ok(Some(parsed))
}

fn write_safe_json_atomic(
    profile: &Path,
    filename: &str,
    value: &Value,
) -> Result<(), &'static str> {
    let root_meta = fs::symlink_metadata(profile).map_err(|_| "storage_unavailable")?;
    if is_symlink_or_reparse(&root_meta) || !root_meta.is_dir() {
        return Err("operation_restricted");
    }
    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir(&state_dir).map_err(|_| "storage_unavailable")?;
        }
        Err(_) => return Err("storage_unavailable"),
    }
    let target = state_dir.join(filename);
    if let Ok(meta) = fs::symlink_metadata(&target)
        && (is_symlink_or_reparse(&meta) || !meta.is_file())
    {
        return Err("operation_restricted");
    }
    let bytes = serde_json::to_vec(value).map_err(|_| "request_failed")?;
    let mut tmp = tempfile::NamedTempFile::new_in(&state_dir).map_err(|_| "storage_unavailable")?;
    tmp.write_all(&bytes).map_err(|_| "storage_unavailable")?;
    tmp.flush().map_err(|_| "storage_unavailable")?;
    tmp.persist(&target).map_err(|_| "storage_unavailable")?;
    Ok(())
}

fn json_i64(value: Option<&Value>) -> i64 {
    value
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64))
        })
        .unwrap_or(0)
}

fn parse_session_row(row: &Value) -> Option<StoredSession> {
    let obj = row.as_object()?;
    let id = obj.get("id")?.as_str()?.trim();
    let agent_id = obj.get("agentId")?.as_str()?.trim();
    let project_path = obj.get("projectPath")?.as_str()?;
    if id.is_empty() || agent_id.is_empty() {
        return None;
    }
    let acp_session_id = obj
        .get("acpSessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let project_owner = obj
        .get("projectOwner")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let (worktree_cwd, worktree_gone) = match obj.get("worktree").and_then(Value::as_object) {
        Some(wt) => {
            let cwd = wt
                .get("cwd")
                .and_then(Value::as_str)
                .or_else(|| wt.get("path").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let gone = wt.get("state").and_then(Value::as_str) == Some("gone")
                || wt.get("removed").and_then(Value::as_str) == Some("branch");
            (cwd, gone)
        }
        None => (None, false),
    };
    let title = obj
        .get("customTitle")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            obj.get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .map(str::to_owned);
    let origin = obj
        .get("origin")
        .and_then(Value::as_str)
        .unwrap_or("user")
        .to_owned();
    let started_by = obj
        .get("startedBy")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let created_at = json_i64(obj.get("createdAt"));
    let updated_at = json_i64(obj.get("updatedAt")).max(created_at);
    let archived = obj.get("archivedAt").is_some_and(|v| !v.is_null());
    let held_outside = obj.get("heldOutside").and_then(Value::as_bool) == Some(true);
    let error = obj
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let queue_len = obj
        .get("queue")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let permission_count = obj
        .get("waitingDecisions")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let config = obj.get("config").and_then(Value::as_object).cloned();

    Some(StoredSession {
        id: id.to_owned(),
        agent_id: agent_id.to_owned(),
        acp_session_id,
        project_path: project_path.to_owned(),
        project_owner,
        worktree_cwd,
        worktree_gone,
        title,
        origin,
        started_by,
        created_at,
        updated_at,
        archived,
        held_outside,
        error,
        queue_len,
        permission_count,
        config,
    })
}

pub(super) fn load_sessions(profile: &Path) -> Result<Vec<StoredSession>, &'static str> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or("corrupt_state")?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("corrupt_state");
    }
    let rows = obj
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or("corrupt_state")?;
    Ok(rows.iter().filter_map(parse_session_row).collect())
}

pub(super) fn load_projects(profile: &Path) -> Result<Vec<StoredProject>, &'static str> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or("corrupt_state")?;
    if obj.get("version").and_then(Value::as_u64) != Some(1) {
        return Err("corrupt_state");
    }
    let rows = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or("corrupt_state")?;
    let mut out = Vec::new();
    for row in rows {
        let Some(p) = row.as_object() else {
            continue;
        };
        let Some(path) = p
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(path)
                    .to_owned()
            });
        let archived = p.get("archivedAt").is_some_and(|v| !v.is_null());
        out.push(StoredProject {
            path: path.to_owned(),
            name,
            archived,
        });
    }
    Ok(out)
}

pub(super) fn append_cli_session(profile: &Path, row: Value) -> Result<(), &'static str> {
    if row["startedBy"].as_str() != Some(CLI_AGENTS_STARTER) {
        return Err("operation_restricted");
    }
    let session_id = row["id"].as_str().ok_or("invalid_request")?;
    let mut doc = match read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )? {
        Some(existing) => {
            if existing["version"].as_u64() != Some(1) || !existing["sessions"].is_array() {
                return Err("corrupt_state");
            }
            existing
        }
        None => json!({ "version": 1, "sessions": [] }),
    };
    let sessions = doc["sessions"].as_array_mut().ok_or("corrupt_state")?;
    if sessions
        .iter()
        .any(|s| s["id"].as_str() == Some(session_id))
    {
        return Err("conflict");
    }
    sessions.push(row);
    write_safe_json_atomic(profile, "sessions.json", &doc)
}

pub(super) fn touch_cli_session(
    profile: &Path,
    session_id: &str,
    updated_at: i64,
    title: Option<&str>,
    error: Option<Option<&str>>,
) -> Result<(), &'static str> {
    let Some(mut doc) = read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    else {
        return Ok(());
    };
    if doc["version"].as_u64() != Some(1) {
        return Err("corrupt_state");
    }
    let Some(sessions) = doc["sessions"].as_array_mut() else {
        return Err("corrupt_state");
    };
    let Some(row) = sessions
        .iter_mut()
        .find(|s| s["id"].as_str() == Some(session_id))
    else {
        return Ok(());
    };
    // Never mutate a session that is not owned by the CLI.
    if row["startedBy"].as_str() != Some(CLI_AGENTS_STARTER) {
        return Err("operation_restricted");
    }
    row["updatedAt"] = json!(updated_at.max(0));
    if let Some(title) = title
        && row["customTitle"].is_null()
        && row["title"].is_null()
    {
        row["title"] = json!(title);
    }
    if let Some(err) = error {
        if let Some(obj) = row.as_object_mut() {
            match err {
                Some(msg) => {
                    obj.insert("error".to_owned(), json!(msg));
                }
                None => {
                    obj.remove("error");
                }
            }
        }
    }
    write_safe_json_atomic(profile, "sessions.json", &doc)
}

pub(super) fn new_uuid_v4() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "request_failed")?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Ok(format!(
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
    ))
}

pub(super) fn iso_utc(ms: i64) -> String {
    let nanos = i128::from(ms.max(0)) * 1_000_000;
    let dt = OffsetDateTime::from_unix_timestamp_nanos(nanos).unwrap_or(OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        dt.year(),
        u8::from(dt.month()),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
        dt.millisecond()
    )
}

pub(super) fn agent_display_label(agents_frame: Option<&Value>, agent_id: &str) -> String {
    if let Some(name) = agents_frame
        .and_then(|v| v["agents"].as_array())
        .and_then(|rows| rows.iter().find(|r| r["id"].as_str() == Some(agent_id)))
        .and_then(|r| r["name"].as_str())
        .filter(|s| !s.trim().is_empty())
    {
        return name.to_owned();
    }
    match modes::harness_of(agent_id) {
        "claude-code" => "Claude Code",
        "codex" => "Codex",
        "opencode" => "OpenCode",
        "pi" => "Pi",
        "deepseek" => "DeepSeek Harness",
        "antigravity" => "Antigravity",
        "gemini" => "Gemini",
        "codebuddy" => "Codebuddy Code",
        "grok" => "Grok",
        "omp" => "OMP",
        "droid" => "Droid",
        _ => agent_id,
    }
    .to_owned()
}

pub(super) fn extract_named_options(
    profile: &Path,
    agent_id: &str,
    config: Option<&serde_json::Map<String, Value>>,
    agents_frame: Option<&Value>,
) -> (Option<NamedValue>, Option<NamedValue>, Option<NamedValue>) {
    let agent_row = agents_frame
        .and_then(|v| v["agents"].as_array())
        .and_then(|rows| rows.iter().find(|r| r["id"].as_str() == Some(agent_id)));
    let offered_modes = agent_row
        .and_then(|r| r["modes"].as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let offered_models = agent_row
        .and_then(|r| r["models"].as_array())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let cached = edits::cached_options(profile, agent_id).unwrap_or(Value::Null);

    let mode = config
        .and_then(|c| c.get("mode").or_else(|| c.get("autonomy_level")))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|id| NamedValue {
            id: id.to_owned(),
            name: modes::mode_display_name(agent_id, id, offered_modes),
        });

    let model = config
        .and_then(|c| c.get("model"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|id| {
            let name = offered_models
                .iter()
                .find(|m| m["id"].as_str() == Some(id))
                .and_then(|m| m["name"].as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(id);
            NamedValue {
                id: id.to_owned(),
                name: name.to_owned(),
            }
        });

    let effort = config
        .and_then(|c| c.get("thought_level").or_else(|| c.get("reasoning_effort")))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|id| {
            let name = find_effort_name(&cached, model.as_ref().map(|m| m.id.as_str()), id)
                .unwrap_or_else(|| id.to_owned());
            NamedValue {
                id: id.to_owned(),
                name,
            }
        });

    (mode, model, effort)
}

fn find_effort_name(cached: &Value, model_id: Option<&str>, effort_id: &str) -> Option<String> {
    if let Some(model) = model_id
        && let Some(choices) = cached["levels"][model]["choices"].as_array()
        && let Some(found) = choices
            .iter()
            .find(|c| c["value"].as_str() == Some(effort_id) || c["id"].as_str() == Some(effort_id))
            .and_then(|c| c["name"].as_str())
            .filter(|s| !s.trim().is_empty())
    {
        return Some(found.to_owned());
    }
    cached["config"]
        .as_array()?
        .iter()
        .find(|o| o["category"] == "thought_level")
        .and_then(|o| o["choices"].as_array())?
        .iter()
        .find(|c| c["value"].as_str() == Some(effort_id) || c["id"].as_str() == Some(effort_id))
        .and_then(|c| c["name"].as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

/// Reads persisted thread turns via `history::open_with_cursor` + `page_with_cursor` (bounded).
pub(super) fn read_persisted_history(
    profile: &Path,
    session: &StoredSession,
    agents_frame: Option<&Value>,
) -> PersistedHistory {
    let (mut mode, mut model, mut effort) = extract_named_options(
        profile,
        &session.agent_id,
        session.config.as_ref(),
        agents_frame,
    );
    let Ok(mut replay) = history::open_with_cursor(profile, 0, 1, &session.id) else {
        return PersistedHistory {
            turns: Vec::new(),
            mode,
            model,
            effort,
        };
    };
    for _ in 0..MAX_HISTORY_PAGES {
        let Some(before) = replay.older else {
            break;
        };
        match history::page_with_cursor(profile, 0, 1, &session.id, before) {
            Ok(next) => replay = next,
            Err(_) => break,
        }
    }
    let Some(frame) = replay
        .frames
        .iter()
        .find(|f| f.get("op").and_then(Value::as_str) == Some("thread"))
    else {
        return PersistedHistory {
            turns: Vec::new(),
            mode,
            model,
            effort,
        };
    };
    if let Some(info) = frame.get("info").and_then(Value::as_object) {
        if mode.is_none()
            && let Some(m) = info
                .get("mode")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            let name = info
                .get("modeName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(m);
            mode = Some(NamedValue {
                id: m.to_owned(),
                name: name.to_owned(),
            });
        }
        if model.is_none()
            && let Some(m) = info
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            let name = info
                .get("modelName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(m);
            model = Some(NamedValue {
                id: m.to_owned(),
                name: name.to_owned(),
            });
        }
        if effort.is_none()
            && let Some(e) = info
                .get("effort")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            let name = info
                .get("effortName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(e);
            effort = Some(NamedValue {
                id: e.to_owned(),
                name: name.to_owned(),
            });
        }
    }

    let messages = frame
        .get("messages")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let turns = reconstruct_turns(messages, &session.agent_id);
    PersistedHistory {
        turns,
        mode,
        model,
        effort,
    }
}

fn reconstruct_turns(messages: &[Value], agent_id: &str) -> Vec<TurnRecord> {
    let mut turns: Vec<TurnRecord> = Vec::new();
    let mut cur_user: Option<String> = None;
    let mut parts: Vec<String> = Vec::new();
    let mut trailing_replies: Vec<String> = Vec::new();

    let flush = |turns: &mut Vec<TurnRecord>,
                 user: Option<String>,
                 parts: &mut Vec<String>,
                 replies: &mut Vec<String>| {
        let Some(user_text) = user else {
            parts.clear();
            replies.clear();
            return;
        };
        let number = (turns.len() as u64) + 1;
        let assistant = parts.join("\n\n");
        let reply = (!replies.is_empty()).then(|| replies.join("\n\n"));
        turns.push(TurnRecord {
            number,
            agent_id: agent_id.to_owned(),
            user: user_text,
            assistant,
            reply,
        });
        parts.clear();
        replies.clear();
    };

    for msg in messages {
        let kind = msg.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "user" => {
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("");
                if msg.get("steered") == Some(&Value::Bool(true)) {
                    if cur_user.is_some() {
                        parts.push(format!("[the user, during the turn]\n{text}"));
                        trailing_replies.clear();
                    }
                } else {
                    flush(
                        &mut turns,
                        cur_user.take(),
                        &mut parts,
                        &mut trailing_replies,
                    );
                    cur_user = Some(text.to_owned());
                }
            }
            "assistant" => {
                let text = msg.get("text").and_then(Value::as_str).unwrap_or("").trim();
                if !text.is_empty() {
                    if cur_user.is_none() {
                        cur_user = Some(String::new());
                    }
                    parts.push(text.to_owned());
                    trailing_replies.push(text.to_owned());
                }
            }
            "tool" => {
                let title = msg.get("title").and_then(Value::as_str).unwrap_or("tool");
                if title == "Thinking" {
                    continue;
                }
                if cur_user.is_some() {
                    let status = msg
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("completed");
                    parts.push(format!("[tool: {title} ({status})]"));
                    trailing_replies.clear();
                }
            }
            _ => {}
        }
    }
    flush(&mut turns, cur_user, &mut parts, &mut trailing_replies);
    turns
}

fn floor_boundary(text: &str, max_bytes: usize) -> usize {
    let mut end = max_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

fn ceil_boundary(text: &str, min_bytes: usize) -> usize {
    let mut start = min_bytes.min(text.len());
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    start
}

pub(super) fn cut_start(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    if max_bytes <= 3 {
        return ".".repeat(max_bytes);
    }
    let limit = floor_boundary(text, max_bytes - 3);
    format!("{}...", &text[..limit])
}

pub(super) fn cut_end(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    if max_bytes <= 3 {
        return ".".repeat(max_bytes);
    }
    let start = ceil_boundary(text, text.len().saturating_sub(max_bytes - 3));
    format!("...{}", &text[start..])
}

fn cut_middle(text: &str, max_bytes: usize, marker: &str, head_ratio: f64) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let overhead = marker.len() + 4;
    if max_bytes <= overhead + 16 {
        return cut_end(text, max_bytes);
    }
    let room = max_bytes - overhead;
    let head_budget = ((room as f64) * head_ratio).floor().max(8.0) as usize;
    let head = cut_start(text, head_budget);
    let tail_budget = room.saturating_sub(head.len());
    let tail = cut_end(text, tail_budget);
    format!("{head}\n\n{marker}\n\n{tail}")
}

/// Formats one turn for `kettu agents history` within `max_bytes` UTF-8 bytes,
/// preserving the final assistant reply when user prompts or tool steps are large.
pub(super) fn format_history_turn(
    user: &str,
    assistant: &str,
    reply: Option<&str>,
    agent_label: &str,
    max_bytes: usize,
) -> String {
    let assistant_raw = if assistant.is_empty() {
        "(no reply)"
    } else {
        assistant
    };
    let prefix = "The user:\n";
    let middle = format!("\n\n{agent_label}:\n");
    let full = format!("{prefix}{user}{middle}{assistant_raw}");
    if full.len() <= max_bytes {
        return full;
    }
    let overhead = prefix.len() + middle.len();
    let body_budget = max_bytes.saturating_sub(overhead);
    let user_want = user.len();
    let assistant_want = assistant_raw.len();
    let user_soft_cap = user_want.min(body_budget / 3);
    let user_floor = user_want.min(MIN_HISTORY_USER_BYTES.min(body_budget / 4));

    let user_budget = if assistant_want <= body_budget.saturating_sub(user_soft_cap) {
        body_budget.saturating_sub(assistant_want)
    } else {
        let reply_need = reply
            .filter(|r| !r.is_empty())
            .map_or(0, |r| r.len() + STEPS_OMITTED_MARKER.len() + 2);
        if reply_need > body_budget.saturating_sub(user_soft_cap) {
            user_soft_cap
                .min(body_budget.saturating_sub(reply_need))
                .max(user_floor)
        } else {
            user_soft_cap
        }
    };

    let user_text = cut_start(user, user_budget);
    let assistant_budget = body_budget.saturating_sub(user_text.len());
    let assistant_text = if assistant.is_empty() {
        cut_start("(no reply)", assistant_budget)
    } else if assistant_raw.len() <= assistant_budget {
        assistant_raw.to_owned()
    } else if let Some(rep) = reply.filter(|r| !r.is_empty()) {
        if rep.len() + STEPS_OMITTED_MARKER.len() + 2 <= assistant_budget {
            format!("{STEPS_OMITTED_MARKER}\n\n{rep}")
        } else if rep.len() <= assistant_budget {
            rep.to_owned()
        } else {
            let with_marker = assistant_budget.saturating_sub(STEPS_OMITTED_MARKER.len() + 2);
            if with_marker >= 128 {
                format!(
                    "{STEPS_OMITTED_MARKER}\n\n{}",
                    cut_middle(rep, with_marker, OMITTED_MARKER, 0.5)
                )
            } else {
                cut_middle(rep, assistant_budget, OMITTED_MARKER, 0.5)
            }
        }
    } else {
        cut_middle(assistant_raw, assistant_budget, OMITTED_MARKER, 0.3)
    };
    format!("{prefix}{user_text}{middle}{assistant_text}")
}
