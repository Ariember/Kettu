use super::*;
use crate::desktop::worktrees::Worktrees;
use rusqlite::OptionalExtension;
use sha2::{Digest, Sha256};

#[cfg(test)]
mod tests;
mod worktree;

use worktree::{
    CheckoutRollbackGuard, WorktreePlan, apply_fork_worktree_row, parse_worktree_choice,
    plan_fork_worktree, post_side_effect_err,
};

const FORK_CARRY_PREFIX: &str = "__fork_carry__:";
const RECOVERED_CARRY_ID: &str = "__recovered__";
const AGENTS_CACHE_VERSION: u64 = 1;
const AGENT_OPTIONS_VERSION: u64 = 1;

const FORK_CARRIED_TITLE_EN: &str = "Forked from an earlier reply (carried context)";
const FORK_CARRIED_DESC_EN: &str = "This Antigravity CLI version natively forks only from the end of a session. This branch keeps the thread up to here and carries that conversation into a new session on your next message.";
const FORK_CARRIED_TITLE_ZH: &str = "已从历史消息点另开会话（上下文延续）";
const FORK_CARRIED_DESC_ZH: &str = "当前 Antigravity CLI 仅原生支持从会话末尾分叉。此分支保留了截至该回复的对话，并在你发送下一条消息时携上述上下文开启新会话。";
const SIDE_APART_TITLE_EN: &str = "Side chat in a session of its own";
const SIDE_APART_TITLE_ZH: &str = "侧聊已单开会话";

const NOT_FORKED_KEYS: &[&str] = &[
    "bot",
    "botDelivery",
    "botResumedAt",
    "startedBy",
    "remoteStartedBy",
    "turnOrigin",
    "turnLevel",
    "turnRole",
    "botTurnRestore",
    "queue",
    "rewound",
    "noForkRewind",
    "carried",
    "pinnedAt",
    "pinScope",
    "archivedAt",
    "autoArchived",
    "leftSubSessions",
    "routine",
    "task",
    "stepAllowedPaths",
    "stepPathBase",
    "interrupted",
    "sessionAlwaysAllow",
    "botOutsideOnly",
    "botDroppedCalls",
    "waitingDecisions",
    "memorySentAt",
    "promptPrefixRef",
    "promptPrefixSnapshot",
    "side",
    "continued",
    "noRewind",
    "unarchivedAt",
    "draftedOn",
    "memorySentTo",
    "systemPromptSentTo",
    "suggestRoute",
    "branchLeafId",
    "pendingInterSession",
    "pendingIdleReports",
    "lastTurn",
    "pullRequests",
    "dismissedReferences",
    "carry",
    "manualUnread",
];

const OTHER_AGENT_DROPS: &[&str] = &["branchLeafId", "configDir", "cache", "model", "config"];

#[derive(Default)]
struct AgentForkCaps {
    fork_session: Option<bool>,
    fork_at_message: Option<bool>,
}

enum ForkMode {
    EmptyLocal,
    ToEarlier { writer: String },
    AntigravityCarried,
}

fn valid_anchor(anchor: &str) -> bool {
    anchor.len() == 64
        && anchor
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn message_anchor(session_id: &str, entry_id: &str) -> String {
    let payload = serde_json::to_string(&(session_id, entry_id))
        .expect("serializing string tuple cannot fail");
    let digest = Sha256::digest(payload.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Reads `settings.json` once to resolve UI locale and ensure `agent_id` is neither disabled nor hidden.
fn check_fork_settings_and_locale(profile: &Path, agent_id: &str) -> ResultOf<bool> {
    let Some(raw) = read_safe_json(profile, &["settings.json"], MAX_SETTINGS_JSON_BYTES)? else {
        return Ok(false);
    };
    let obj = require_object(&raw)?;
    if let Some(v) = obj.get("version") {
        let ver = json_safe_nonneg_u64(v).ok_or(FAILED)?;
        if ver > SETTINGS_VERSION {
            return Err(FAILED);
        }
    }
    if obj
        .get("disabledAgents")
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(agent_id)))
    {
        return Err("agent_unavailable");
    }
    if let Some(agent_cfg) = obj
        .get("agents")
        .and_then(Value::as_object)
        .and_then(|agents| agents.get(agent_id))
        .and_then(Value::as_object)
        && (agent_cfg.get("hidden").and_then(Value::as_bool) == Some(true)
            || agent_cfg.get("enabled").and_then(Value::as_bool) == Some(false))
    {
        return Err("agent_unavailable");
    }
    Ok(obj
        .get("general")
        .and_then(Value::as_object)
        .and_then(|g| g.get("language"))
        .and_then(Value::as_str)
        == Some("zh-CN"))
}

/// Reads cached agent fork capabilities from `state/agents.json`.
fn read_agent_fork_caps(profile: &Path, agent_id: &str) -> ResultOf<AgentForkCaps> {
    let Some(raw) = read_safe_json(profile, &["state", "agents.json"], MAX_AUX_JSON_BYTES)? else {
        return Ok(AgentForkCaps::default());
    };
    let obj = require_object(&raw)?;
    require_version(obj, AGENTS_CACHE_VERSION)?;
    let Some(entry) = obj
        .get("agents")
        .and_then(Value::as_object)
        .and_then(|m| m.get(agent_id))
        .and_then(Value::as_object)
    else {
        return Ok(AgentForkCaps::default());
    };
    let caps = entry
        .get("init")
        .and_then(Value::as_object)
        .and_then(|init| init.get("capabilities"))
        .and_then(Value::as_object)
        .or_else(|| entry.get("capabilities").and_then(Value::as_object));
    Ok(AgentForkCaps {
        fork_session: caps
            .and_then(|c| c.get("forkSession"))
            .and_then(Value::as_bool),
        fork_at_message: caps
            .and_then(|c| c.get("forkAtMessage"))
            .and_then(Value::as_bool),
    })
}

/// Reads cached config options for `agent_id` from `state/agent-options.json`.
fn read_agent_options_config(profile: &Path, agent_id: &str) -> ResultOf<Value> {
    let Some(raw) = read_safe_json(
        profile,
        &["state", "agent-options.json"],
        MAX_AUX_JSON_BYTES,
    )?
    else {
        return Ok(json!([]));
    };
    let obj = require_object(&raw)?;
    require_version(obj, AGENT_OPTIONS_VERSION)?;
    let Some(config) = obj
        .get("agents")
        .and_then(Value::as_object)
        .and_then(|m| m.get(agent_id))
        .and_then(Value::as_object)
        .and_then(|entry| entry.get("config"))
    else {
        return Ok(json!([]));
    };
    if !config.is_array() {
        return Err(FAILED);
    }
    Ok(config.clone())
}

pub(super) fn fork_base(title: &str) -> &str {
    if let Some(base) = title.strip_suffix(" (fork)")
        && !base.is_empty()
    {
        return base;
    }
    if let Some(rest) = title.strip_suffix(')')
        && let Some((base, num)) = rest.rsplit_once(" (fork ")
        && !base.is_empty()
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
    {
        return base;
    }
    if let Some(base) = title.strip_suffix("（副本）")
        && !base.is_empty()
    {
        return base;
    }
    if let Some(rest) = title.strip_suffix('）')
        && let Some((base, num)) = rest.rsplit_once("（副本 ")
        && !base.is_empty()
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
    {
        return base;
    }
    title
}

pub(super) fn fork_title(base: &str, taken: &HashSet<String>, zh: bool) -> String {
    let first = if zh {
        format!("{base}（副本）")
    } else {
        format!("{base} (fork)")
    };
    if !taken.contains(&first) {
        return first;
    }
    let mut n = 1u64;
    loop {
        let candidate = if zh {
            format!("{base}（副本 {n}）")
        } else {
            format!("{base} (fork {n})")
        };
        if !taken.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn is_fork_carried_notice(entry: &Value) -> bool {
    if entry.get("kind").and_then(Value::as_str) != Some("notice") {
        return false;
    }
    matches!(
        entry.get("title").and_then(Value::as_str),
        Some(
            FORK_CARRIED_TITLE_EN
                | FORK_CARRIED_TITLE_ZH
                | SIDE_APART_TITLE_EN
                | SIDE_APART_TITLE_ZH
        )
    )
}

fn id_number(id: &str) -> u64 {
    let Some((prefix, rest)) = id.split_once(':') else {
        return 0;
    };
    if prefix.is_empty()
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return 0;
    }
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return 0;
    }
    rest.parse::<u64>().unwrap_or(0)
}

fn is_external_entry_id(id: &str) -> bool {
    id.starts_with("m:")
        || id.starts_with("t:")
        || id.starts_with("c:")
        || id.starts_with("sm:")
        || id.starts_with("p:")
}

fn settle_entry(entry: &mut Value) {
    let Some(obj) = entry.as_object_mut() else {
        return;
    };
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let null_field = |obj: &Map<String, Value>, k: &str| obj.get(k).is_some_and(Value::is_null);
    match kind.as_str() {
        "user" => {
            if let Some(next) = obj
                .get("quickReply")
                .and_then(Value::as_object)
                .filter(|qr| {
                    qr.get("pendingRead") == Some(&Value::Bool(true))
                        || qr.get("pendingReply") == Some(&Value::Bool(true))
                })
                .map(|qr| {
                    qr.get("text")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map_or(Value::Null, |t| json!({ "text": t }))
                })
            {
                obj.insert("quickReply".to_owned(), next);
            }
        }
        "agent" | "thought" if obj.get("streaming") == Some(&Value::Bool(true)) => {
            obj.insert("streaming".to_owned(), Value::Bool(false));
        }
        "compaction" if obj.get("status").and_then(Value::as_str) == Some("in_progress") => {
            obj.insert("status".to_owned(), json!("cancelled"));
        }
        "tool" => {
            if matches!(
                obj.get("status").and_then(Value::as_str),
                Some("pending" | "in_progress")
            ) {
                obj.insert("status".to_owned(), json!("cancelled"));
            }
            if let Some(drawing) = obj.get_mut("drawing").and_then(Value::as_object_mut)
                && drawing.get("state").and_then(Value::as_str) == Some("drawing")
            {
                drawing.insert("state".to_owned(), json!("left"));
            }
            if let Some(has_q) = obj.get("permission").filter(|v| !v.is_null()).map(|perm| {
                perm.get("questions")
                    .is_some_and(|v| !v.is_null() && *v != Value::Bool(false))
                    || obj.get("question").is_some_and(|v| !v.is_null())
            }) {
                if has_q {
                    obj.insert("questionEnd".to_owned(), json!("interrupted"));
                }
                obj.insert("permission".to_owned(), Value::Null);
                obj.insert("permissionResult".to_owned(), json!("withdrawn"));
            }
        }
        "browser_origin" | "device_access" | "surface_access" | "computer_app" | "project_mcp"
        | "project_hooks"
            if null_field(obj, "decision") =>
        {
            obj.insert("decision".to_owned(), json!("timeout"));
        }
        "computer_setup" if null_field(obj, "outcome") => {
            obj.insert("outcome".to_owned(), json!("timeout"));
        }
        "file_access"
            if obj.get("source").and_then(Value::as_str) == Some("tool")
                && null_field(obj, "outcome") =>
        {
            obj.insert("outcome".to_owned(), json!("declined"));
        }
        "control_ask" | "settings_change" | "routine_change" | "mcp_change"
        | "extension_change" | "bot_change"
            if null_field(obj, "outcome") =>
        {
            obj.insert("outcome".to_owned(), json!("ended"));
        }
        "market_publish" if null_field(obj, "outcome") => {
            obj.insert("outcome".to_owned(), json!({"kind": "ended"}));
        }
        "market_publish"
            if matches!(
                obj.get("outcome")
                    .and_then(|v| v.get("kind"))
                    .and_then(Value::as_str),
                Some("publishing" | "unlisting" | "deleting")
            ) =>
        {
            obj.insert("outcome".to_owned(), json!({"kind": "interrupted"}));
        }
        "bot_target_access" | "bot_ssh_access" if null_field(obj, "outcome") => {
            obj.insert("outcome".to_owned(), json!({"decision": "ended"}));
        }
        "bot_work_request" if obj.get("permission").is_some_and(|v| !v.is_null()) => {
            obj.insert("permission".to_owned(), Value::Null);
            obj.insert("permissionResult".to_owned(), json!("withdrawn"));
        }
        "genui" if obj.get("status").and_then(Value::as_str) == Some("waiting") => {
            obj.insert("status".to_owned(), json!("dismissed"));
        }
        "decision"
            if obj.get("status").and_then(Value::as_str) == Some("waiting")
                && obj.get("blocking") == Some(&Value::Bool(true)) =>
        {
            obj.insert("status".to_owned(), json!("expired"));
            obj.insert("blocking".to_owned(), Value::Bool(false));
        }
        "ssh_access" if null_field(obj, "outcome") => {
            obj.insert("outcome".to_owned(), json!({"kind": "ended"}));
        }
        "ssh_exec" if null_field(obj, "outcome") => {
            obj.insert("phase".to_owned(), json!("settled"));
            obj.insert("outcome".to_owned(), json!({"kind": "ended"}));
        }
        _ => {}
    }
}

/// Mirrors `carriedBoundaryIndex` in `src/agent-host/sessions/fork.ts`.
fn carried_boundary_index(entries: &[db::StoredEntryRow], raw: &Value) -> ResultOf<isize> {
    let mut boundary: isize = entries
        .iter()
        .rposition(|e| e.kind == "takeover")
        .map_or(-1, |i| i as isize);

    let note_index = |boundary: &mut isize, id: &str| {
        if let Some(idx) = entries.iter().position(|e| e.entry_id == id) {
            let idx = idx as isize;
            if idx > *boundary {
                *boundary = idx;
            }
        }
    };

    if let Some(carry_val) = raw.get("carry").filter(|v| !v.is_null()) {
        let eid = carry_val
            .as_object()
            .and_then(|o| o.get("entryId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(FAILED)?;
        if eid == RECOVERED_CARRY_ID {
            boundary = boundary.max(entries.len() as isize);
        } else {
            note_index(
                &mut boundary,
                eid.strip_prefix(FORK_CARRY_PREFIX).unwrap_or(eid),
            );
        }
    }

    if let Some(carried_val) = raw.get("carried").filter(|v| !v.is_null()) {
        let obj = carried_val.as_object().ok_or(FAILED)?;
        let entry_id = obj
            .get("entryId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(FAILED)?;
        let carry_eid = obj
            .get("carry")
            .and_then(Value::as_object)
            .and_then(|c| c.get("entryId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(FAILED)?;
        if carry_eid == RECOVERED_CARRY_ID {
            note_index(&mut boundary, entry_id);
        } else if let Some(fork_notice) = carry_eid.strip_prefix(FORK_CARRY_PREFIX) {
            note_index(&mut boundary, entry_id);
            note_index(&mut boundary, fork_notice);
        } else {
            note_index(&mut boundary, carry_eid);
        }
    }

    for i in (0..entries.len()).rev() {
        if (i as isize) <= boundary {
            break;
        }
        if is_fork_carried_notice(&entries[i].value) {
            boundary = i as isize;
            break;
        }
    }
    Ok(boundary)
}

fn first_agent_of<'a>(record: &'a SessionRecord, raw: &'a Value) -> ResultOf<&'a str> {
    match raw.get("earlier") {
        None | Some(Value::Null) => Ok(record.agent_id.as_str()),
        Some(Value::Array(items)) if items.is_empty() => Ok(record.agent_id.as_str()),
        Some(Value::Array(items)) => items[0]
            .get("agentId")
            .and_then(Value::as_str)
            .filter(|s| is_agent_id(s))
            .ok_or(FAILED),
        Some(_) => Err(FAILED),
    }
}

fn writer_of(entries: &[db::StoredEntryRow], at_idx: usize, first_agent: &str) -> ResultOf<String> {
    let mut agent = first_agent.to_owned();
    for entry in &entries[..at_idx] {
        if entry.kind == "takeover" {
            let next = entry
                .value
                .get("agentId")
                .and_then(Value::as_str)
                .filter(|s| is_agent_id(s))
                .ok_or(FAILED)?;
            agent = next.to_owned();
        }
    }
    Ok(agent)
}

/// Returns true when any copied drawing tool points inside `<profile>/generated-images`,
/// which requires `Drawings.carried` to copy the downloaded image into the fork's folder.
fn has_generated_image_drawing(profile: &Path, entries: &[Value]) -> bool {
    let gen_dir = profile.join("generated-images");
    let mut roots = Vec::with_capacity(2);
    let raw = gen_dir.to_string_lossy().into_owned();
    if !raw.is_empty() {
        roots.push(raw);
    }
    if let Ok(canon) = fs::canonicalize(&gen_dir) {
        let s = canon.to_string_lossy().into_owned();
        if !s.is_empty() && !roots.contains(&s) {
            roots.push(s);
        }
    }
    entries.iter().any(|entry| {
        entry.get("kind").and_then(Value::as_str) == Some("tool")
            && entry
                .get("drawing")
                .is_some_and(|v| !v.is_null() && *v != Value::Bool(false))
            && entry
                .get("locations")
                .and_then(Value::as_array)
                .is_some_and(|locs| {
                    locs.iter().any(|loc| {
                        loc.get("path")
                            .and_then(Value::as_str)
                            .is_some_and(|p| roots.iter().any(|r| is_inside(p, r, HOST_IS_WINDOWS)))
                    })
                })
    })
}

fn collect_blob_hashes(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_blob_hashes(item, out);
            }
        }
        Value::Object(map) => {
            if let Some(hash) = map.get("blob").and_then(Value::as_str)
                && db::is_valid_blob_hash(hash)
            {
                out.insert(hash.to_owned());
            }
            for v in map.values() {
                collect_blob_hashes(v, out);
            }
        }
        _ => {}
    }
}

/// Mirrors `forkSlice` in `src/agent-host/sessions/fork.ts`: validates that `target_idx` is the
/// final `agent` reply in its turn and returns `Some(&entries[..end])`, or `None` when the
/// target ends the latest turn without `force_point` (whole-session fork).
fn fork_slice(
    entries: &[db::StoredEntryRow],
    target_idx: usize,
    force_point: bool,
) -> ResultOf<Option<&[db::StoredEntryRow]>> {
    let target = entries.get(target_idx).ok_or("invalid_entry")?;
    if target.kind != "agent" {
        return Err("invalid_entry");
    }
    let mut end = target_idx + 1;
    let mut saw_turn_end = false;
    while end < entries.len() {
        let next = &entries[end];
        let is_user_turn =
            next.kind == "user" && next.value.get("steered") != Some(&Value::Bool(true));
        let is_bg_ended =
            next.kind == "notice" && next.value.get("backgroundEnded") == Some(&Value::Bool(true));
        if is_user_turn
            || next.kind == "takeover"
            || is_bg_ended
            || is_fork_carried_notice(&next.value)
        {
            break;
        }
        if saw_turn_end
            && matches!(
                next.kind.as_str(),
                "agent" | "thought" | "tool" | "compaction"
            )
        {
            break;
        }
        if next.kind == "turn_end" {
            saw_turn_end = true;
        }
        end += 1;
    }
    if entries[target_idx + 1..end]
        .iter()
        .any(|e| e.kind == "agent")
    {
        return Err("invalid_entry");
    }
    if end == entries.len() && !force_point {
        return Ok(None);
    }
    Ok(Some(&entries[..end]))
}

/// Mirrors `isolateCopiedEntries` in `src/agent-host/sessions/fork.ts`.
fn isolate_copied_entries(raw_entries: &[Value], counter: &mut u64) -> Vec<Value> {
    let mut id_map: HashMap<String, String> = HashMap::new();
    for entry in raw_entries {
        if let Some(id) = entry.get("id").and_then(Value::as_str)
            && is_external_entry_id(id)
        {
            *counter += 1;
            id_map.insert(id.to_owned(), format!("e:{}", *counter));
        }
    }
    let mut out = Vec::with_capacity(raw_entries.len());
    for raw in raw_entries {
        let mut copy = raw.clone();
        settle_entry(&mut copy);
        if let Some(obj) = copy.as_object_mut() {
            if let Some(id) = obj.get("id").and_then(Value::as_str).map(str::to_owned)
                && let Some(next_id) = id_map.get(&id)
            {
                obj.insert("id".to_owned(), json!(next_id));
            }
            if let Some(after) = obj.get("after").and_then(Value::as_str).map(str::to_owned)
                && let Some(next_after) = id_map.get(&after)
            {
                obj.insert("after".to_owned(), json!(next_after));
            }
            if obj.get("kind").and_then(Value::as_str) == Some("tool")
                && let Some(drawing_of) = obj
                    .get("drawingOf")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                && let Some(next_drawing_of) = id_map.get(&drawing_of)
            {
                obj.insert("drawingOf".to_owned(), json!(next_drawing_of));
            }
            if obj.get("kind").and_then(Value::as_str) == Some("user") {
                obj.remove("agentRef");
            }
        }
        out.push(copy);
    }
    out
}

fn last_agent_entry_id(entries: &[Value]) -> Option<String> {
    entries.iter().rev().find_map(|entry| {
        (entry.get("kind").and_then(Value::as_str) == Some("agent"))
            .then(|| entry.get("id").and_then(Value::as_str).map(str::to_owned))
            .flatten()
    })
}

fn has_set_aside_rows(conn: &rusqlite::Connection, session_id: &str) -> ResultOf<bool> {
    if !db::table_exists(conn, "set_aside")? {
        return Ok(false);
    }
    conn.query_row(
        "SELECT 1 FROM set_aside WHERE session_id = ?1 LIMIT 1",
        [session_id],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
    .map_err(|_| FAILED)
}

pub(super) fn fork_session(
    management: &Management,
    profile: &Path,
    directory: &Directory,
    records: &[SessionRecord],
    store: &mut Index<'_>,
    data: &Value,
    active_sessions: &Handles,
    now: u64,
) -> ResultOf<Value> {
    let worktrees = Worktrees::default();
    fork_session_with_worktrees(
        management,
        profile,
        directory,
        records,
        store,
        data,
        active_sessions,
        &worktrees,
        now,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn fork_session_with_worktrees(
    management: &Management,
    profile: &Path,
    directory: &Directory,
    records: &[SessionRecord],
    store: &mut Index<'_>,
    data: &Value,
    active_sessions: &Handles,
    worktrees: &Worktrees,
    now: u64,
) -> ResultOf<Value> {
    fields(data, &["handle", "worktree", "anchor"])?;
    let handle = text(&data["handle"], 64)?;
    let worktree_choice = parse_worktree_choice(data.get("worktree"))?;
    let anchor = match data.get("anchor") {
        None => None,
        Some(v) => {
            let s = v.as_str().filter(|s| valid_anchor(s)).ok_or(INVALID)?;
            Some(s)
        }
    };
    check_host_pending_state(profile)?;

    let key = match lookup(active_sessions, &data["handle"]) {
        Ok(key) => key.to_owned(),
        Err("not_found")
            if management
                .archived_sessions
                .values()
                .any(|(_, h)| h == handle) =>
        {
            return Err("conflict");
        }
        Err(err) => return Err(err),
    };
    let &record = directory.records.get(key.as_str()).ok_or("not_found")?;
    if record.archived_at.is_some() {
        return Err("conflict");
    }
    if record.parent_id.is_some() || record.origin == SessionOrigin::Subagent {
        return Err(RESTRICTED);
    }
    if record.origin != SessionOrigin::User {
        return Err(RESTRICTED);
    }
    if !linkable_session(record) || !is_listed_session(record, &directory.records) {
        return Err(RESTRICTED);
    }
    let before = directory.project(record, handle)?;
    if before["permissionCount"] != 0 {
        return Err("session_busy");
    }

    let raw = store.value["sessions"]
        .as_array()
        .ok_or(FAILED)?
        .iter()
        .find(|r| r["id"] == key)
        .ok_or("not_found")?
        .clone();

    if !raw["queue"].is_null() && !raw["queue"].as_array().is_some_and(Vec::is_empty) {
        return Err("session_busy");
    }
    if !raw["pendingInterSession"].is_null()
        && !raw["pendingInterSession"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        return Err("session_busy");
    }
    if !raw["interrupted"].is_null()
        || !raw["continueAt"].is_null()
        || has_folder_question(profile, &key)?
    {
        return Err("session_busy");
    }
    if !raw["rewound"].is_null() {
        return Err("conflict");
    }
    if !raw["movedChat"].is_null()
        || !raw["imported"].is_null()
        || !raw["outside"].is_null()
        || !raw["outsideTail"].is_null()
        || !raw["agentWorktree"].is_null()
        || !raw["lastRequestReport"].is_null()
        || !raw["side"].is_null()
        || !raw["bot"].is_null()
        || !raw["routine"].is_null()
        || !raw["task"].is_null()
    {
        return Err(RESTRICTED);
    }

    let keep_started_outside = !raw["remoteStartedBy"].is_null();
    if !raw["startedBy"].is_null()
        && raw["startedOutside"] != Value::Bool(true)
        && !keep_started_outside
    {
        return Err(RESTRICTED);
    }

    let acp_session_id = raw["acpSessionId"].as_str().ok_or(FAILED)?.to_owned();
    let carry_entry_id = match raw.get("carry") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_object()
                .and_then(|o| o.get("entryId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .ok_or(FAILED)?
                .to_owned(),
        ),
    };
    let carry_notice_id = carry_entry_id
        .as_deref()
        .and_then(|id| id.strip_prefix(FORK_CARRY_PREFIX));

    let mut source_title = record
        .custom_title
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| record.title.as_deref().and_then(sanitized_title));

    let mut worktree_plan =
        plan_fork_worktree(record, &raw, worktree_choice, source_title.as_deref())?;

    // Open threads.db RW before any filesystem mutation so schema/sidecar/lock failures abort cleanly.
    let mut threads_conn = db::open_threads_write(profile)?;
    let stored = match threads_conn.as_ref() {
        Some(conn) => {
            db::check_thread_row_idle(conn, &key)?;
            if has_set_aside_rows(conn, &key)? {
                return Err("conflict");
            }
            let data = db::read_stored_thread(conn, &key)?;
            if let Some(ref s) = data
                && (s.agent_id != record.agent_id || s.acp_session_id != acp_session_id)
            {
                return Err("conflict");
            }
            data
        }
        None => None,
    };

    if source_title.is_none()
        && let Some(title) = stored
            .as_ref()
            .and_then(|s| s.session_json.get("title"))
            .and_then(Value::as_str)
            .and_then(sanitized_title)
    {
        if let WorktreePlan::CreateNew(ref mut req) = worktree_plan
            && req.text.is_empty()
        {
            req.text = title.clone();
        }
        source_title = Some(title);
    }

    let entries = stored.as_ref().map_or(&[][..], |s| s.entries.as_slice());
    let boundary = carried_boundary_index(entries, &raw)?;
    let is_agy = harness_of(&record.agent_id) == "antigravity";

    let (cut, writer, before_boundary, target_has_msg_id) = match anchor {
        Some(target_anchor) => {
            let idx = entries
                .iter()
                .position(|e| message_anchor(&key, &e.entry_id) == target_anchor)
                .ok_or("invalid_entry")?;
            let force_point = (idx as isize) < boundary;
            let sliced = fork_slice(entries, idx, force_point)?;
            let first_agent = first_agent_of(record, &raw)?;
            let writer = writer_of(entries, idx, first_agent)?;
            let before = sliced.is_some() && (idx as isize) < boundary;
            let has_msg_id =
                parse_entry_id(&entries[idx].entry_id).is_some_and(|id| id.starts_with("m:"));
            (sliced, writer, before, has_msg_id)
        }
        None => (None, record.agent_id.clone(), false, false),
    };

    if stored.is_none() && !acp_session_id.is_empty() {
        return Err("conflict");
    }

    let (mode, selected_slice): (ForkMode, &[db::StoredEntryRow]) = if let Some(sliced) = cut
        && (writer != record.agent_id || (before_boundary && !is_agy))
    {
        (ForkMode::ToEarlier { writer }, sliced)
    } else if let Some(sliced) = cut
        && before_boundary
        && is_agy
    {
        (ForkMode::AntigravityCarried, sliced)
    } else if is_agy && acp_session_id.is_empty() && carry_notice_id.is_some() {
        (ForkMode::AntigravityCarried, cut.unwrap_or(entries))
    } else if is_agy && let Some(sliced) = cut {
        (ForkMode::AntigravityCarried, sliced)
    } else if acp_session_id.is_empty() && carry_entry_id.is_none() {
        if entries.is_empty() {
            (ForkMode::EmptyLocal, &[])
        } else if is_agy {
            (ForkMode::AntigravityCarried, entries)
        } else {
            (
                ForkMode::ToEarlier {
                    writer: record.agent_id.clone(),
                },
                entries,
            )
        }
    } else {
        return Err("agent_unavailable");
    };

    let target_agent_id = match &mode {
        ForkMode::ToEarlier { writer } => writer.as_str(),
        ForkMode::EmptyLocal | ForkMode::AntigravityCarried => record.agent_id.as_str(),
    };
    if !valid_live_agent_id(target_agent_id) {
        return Err("agent_unavailable");
    }
    let is_zh = check_fork_settings_and_locale(profile, target_agent_id)?;
    match &mode {
        ForkMode::ToEarlier { .. } => {}
        ForkMode::EmptyLocal => {
            let caps = read_agent_fork_caps(profile, target_agent_id)?;
            if caps.fork_session == Some(false) {
                return Err("agent_unavailable");
            }
        }
        ForkMode::AntigravityCarried => {
            let caps = read_agent_fork_caps(profile, target_agent_id)?;
            if !acp_session_id.is_empty() {
                if caps.fork_session != Some(true) {
                    return Err("agent_unavailable");
                }
                if !before_boundary && target_has_msg_id && caps.fork_at_message != Some(false) {
                    return Err("agent_unavailable");
                }
            } else if caps.fork_session == Some(false) {
                return Err("agent_unavailable");
            }
        }
    }

    let mut kept: Vec<Value> = selected_slice
        .iter()
        .map(|e| &e.value)
        .filter(|entry| {
            entry.get("kind").and_then(Value::as_str) != Some("subagent")
                && (matches!(mode, ForkMode::ToEarlier { .. })
                    || carry_notice_id
                        .is_none_or(|cid| entry.get("id").and_then(Value::as_str) != Some(cid)))
        })
        .cloned()
        .collect();
    if matches!(mode, ForkMode::AntigravityCarried) {
        while kept.last().is_some_and(is_fork_carried_notice) {
            kept.pop();
        }
    }
    if has_generated_image_drawing(profile, &kept) {
        return Err(RESTRICTED);
    }

    let kept_original_ids: HashSet<String> = kept
        .iter()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_owned))
        .collect();

    let mut counter: u64 = 0;
    for entry in &kept {
        if let Some(id) = entry.get("id").and_then(Value::as_str) {
            counter = counter.max(id_number(id));
        }
    }
    let mut isolated = isolate_copied_entries(&kept, &mut counter);

    let mut blob_hashes = HashSet::new();
    for entry in &isolated {
        collect_blob_hashes(entry, &mut blob_hashes);
    }

    let (fork_carry, fork_config) = match &mode {
        ForkMode::EmptyLocal => {
            let config = stored
                .as_ref()
                .and_then(|s| s.session_json.get("config"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            (None, config)
        }
        ForkMode::AntigravityCarried => {
            let config = stored
                .as_ref()
                .and_then(|s| s.session_json.get("config"))
                .cloned()
                .unwrap_or_else(|| json!([]));
            let carry = if !isolated.is_empty() {
                counter += 1;
                let notice_id = format!("e:{counter}");
                let mut notice = json!({
                    "kind": "notice",
                    "id": notice_id,
                    "severity": "info",
                    "title": if is_zh { FORK_CARRIED_TITLE_ZH } else { FORK_CARRIED_TITLE_EN },
                    "description": if is_zh { FORK_CARRIED_DESC_ZH } else { FORK_CARRIED_DESC_EN },
                });
                if let Some(after) = last_agent_entry_id(&isolated) {
                    notice["after"] = json!(after);
                }
                isolated.push(notice);
                Some(json!({
                    "entryId": format!("{FORK_CARRY_PREFIX}{notice_id}"),
                    "fromTurn": 1,
                }))
            } else {
                None
            };
            (carry, config)
        }
        ForkMode::ToEarlier { writer } => {
            let config = read_agent_options_config(profile, writer)?;
            counter += 1;
            let entry_id = format!("e:{counter}");
            let mut takeover = json!({
                "kind": "takeover",
                "id": entry_id,
                "agentId": writer,
                "turns": 0,
                "omitted": 0,
                "carried": "",
            });
            if let Some(after) = last_agent_entry_id(&isolated) {
                takeover["after"] = json!(after);
            }
            isolated.push(takeover);
            (
                Some(json!({
                    "entryId": entry_id,
                    "fromTurn": 1,
                })),
                config,
            )
        }
    };

    let taken_titles: HashSet<String> = records
        .iter()
        .filter(|r| {
            r.archived_at.is_none()
                && path_key(&r.project_path, HOST_IS_WINDOWS)
                    == path_key(&record.project_path, HOST_IS_WINDOWS)
        })
        .filter_map(|r| {
            r.custom_title
                .clone()
                .or_else(|| r.title.as_deref().and_then(sanitized_title))
        })
        .collect();
    let next_title = source_title
        .as_deref()
        .map(|t| fork_title(fork_base(t), &taken_titles, is_zh));

    if !store.value["sessions"].is_array() {
        return Err(FAILED);
    }
    let fork_id = random_uuid_v4()?;
    let fork_handle = mint_exclusive_handle(active_sessions, &management.archived_sessions)?;

    // Side-effect boundary: create linked worktree checkout only after all pre-checks pass.
    // Once created, `checkout_guard` rolls it back automatically on any subsequent failure.
    let checkout_guard = match worktree_plan {
        WorktreePlan::CreateNew(ref request) => Some(CheckoutRollbackGuard::create(
            worktrees,
            profile,
            &record.project_path,
            request,
        )?),
        WorktreePlan::None | WorktreePlan::ShareExisting => None,
    };

    let mut fork_row = raw;
    for k in NOT_FORKED_KEYS {
        forget(&mut fork_row, k);
    }
    if matches!(mode, ForkMode::ToEarlier { .. }) {
        for k in OTHER_AGENT_DROPS {
            forget(&mut fork_row, k);
        }
    }
    if keep_started_outside {
        fork_row["startedOutside"] = json!(true);
    }
    fork_row["id"] = json!(fork_id);
    fork_row["agentId"] = json!(target_agent_id);
    fork_row["origin"] = json!("user");
    fork_row["parentId"] = Value::Null;
    fork_row["acpSessionId"] = json!("");
    fork_row["createdAt"] = json!(now);
    fork_row["updatedAt"] = json!(now);
    fork_row["lastViewedAt"] = json!(now);
    fork_row["branch"] = Value::Null;
    fork_row["title"] = match &next_title {
        Some(t) => json!(t),
        None => Value::Null,
    };
    set_optional(
        &mut fork_row,
        "customTitle",
        next_title.as_ref().map(|t| json!(t)),
    );
    if let Some(carry) = fork_carry {
        fork_row["carry"] = carry;
    }
    apply_fork_worktree_row(
        &mut fork_row,
        checkout_guard.as_ref().map(CheckoutRollbackGuard::created),
    );

    if let Some(earlier) = fork_row.get("earlier").and_then(Value::as_array) {
        let filtered: Vec<Value> = earlier
            .iter()
            .filter(|item| {
                item.get("endedAt")
                    .and_then(Value::as_str)
                    .is_some_and(|ended| kept_original_ids.contains(ended))
            })
            .cloned()
            .map(|mut item| {
                item["acpSessionId"] = json!("");
                item
            })
            .collect();
        set_optional(
            &mut fork_row,
            "earlier",
            (!filtered.is_empty()).then_some(Value::Array(filtered)),
        );
    }

    // Validate the forked record & wire projection BEFORE persisting to threads.db or sessions.json.
    let parsed_fork = parse_single_session_strict(&fork_row).map_err(post_side_effect_err)?;
    let mut projected = directory
        .project(&parsed_fork, &fork_handle)
        .map_err(post_side_effect_err)?;
    if checkout_guard.is_some()
        && let Some(wt_obj) = projected.get_mut("worktree").and_then(Value::as_object_mut)
    {
        // Persisted `session.worktree.pending = true` signals the broker to call `prepare_worktree`
        // immediately after commit; report `"setup"` rather than `"setup-failed"` on the wire.
        wt_obj.insert("state".to_owned(), json!("setup"));
    }

    // Persist thread first (creating threads.db safely when absent), then atomically save
    // sessions.json; roll back both thread row and created worktree if save fails.
    if threads_conn.is_none() {
        crate::desktop::threads::create_if_missing(profile).map_err(post_side_effect_err)?;
        threads_conn = db::open_threads_write(profile).map_err(post_side_effect_err)?;
    }
    let fork_session_json = json!({
        "title": next_title,
        "config": fork_config,
        "commands": [],
        "usage": null,
        "subagent": null,
        "context": null,
        "sideChat": null,
        "speed": null,
        "lastRequest": null,
        "turnCache": null,
    });
    let conn = threads_conn.as_mut().ok_or(FAILED)?;
    db::write_forked_thread(
        conn,
        &key,
        &fork_id,
        target_agent_id,
        &fork_session_json,
        &isolated,
        &blob_hashes,
        now,
    )
    .map_err(post_side_effect_err)?;

    store.value["sessions"]
        .as_array_mut()
        .ok_or(FAILED)?
        .push(fork_row);
    if let Err(err) = store.save() {
        if let Some(arr) = store.value["sessions"].as_array_mut() {
            arr.pop();
        }
        if let Some(ref mut conn) = threads_conn {
            let _ = db::remove_threads(profile, conn, std::slice::from_ref(&fork_id));
        }
        return Err(post_side_effect_err(err));
    }

    if let Some(guard) = checkout_guard {
        let _committed = guard.commit();
    }

    Ok(json!({
        "action": "fork",
        "session": projected,
    }))
}
