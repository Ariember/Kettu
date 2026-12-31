use super::*;
use crate::desktop::{entries::read_column, read_database};

const PAGE_ENTRIES: i64 = 60;
const PAGE_LIMIT: i64 = 500;
const MAX_PAGE_SCAN_ROWS: usize = 1_000;
const MAX_NOTICES: usize = 16;
const MAX_REFERENCES: usize = 16;
const MAX_ENTRY_ID_CHARS: usize = 200;
const PROJECT_MCP_VERSION: u64 = 3;
const PROJECT_HOOKS_VERSION: u64 = 2;
const AGENTS_VERSION: u64 = 1;
const AGENT_PROVIDERS_VERSION: u64 = 1;

fn sanitize_control_text(value: &str, max_utf16: usize) -> String {
    let mut out = String::new();
    let mut units = 0usize;
    for ch in value.chars() {
        if ch == '\0' {
            continue;
        }
        let len = ch.len_utf16();
        if units + len > max_utf16 {
            break;
        }
        out.push(ch);
        units += len;
    }
    out
}

fn sanitize_provider_view(value: Option<&Value>) -> Option<Value> {
    let obj = value?.as_object()?;
    let provider_id = obj.get("providerId")?.as_str()?.trim();
    let model = obj.get("model")?.as_str()?.trim();
    if provider_id.is_empty() || model.is_empty() {
        return None;
    }
    let mut out = json!({
        "providerId": provider_id,
        "model": model,
    });
    if let Some(protocol) = obj
        .get("protocol")
        .and_then(Value::as_str)
        .filter(|p| matches!(*p, "anthropic" | "chat" | "responses" | "gemini"))
    {
        out["protocol"] = json!(protocol);
    }
    Some(out)
}

fn folder_variants(cwd: &str) -> HashSet<String> {
    let mut keys = HashSet::new();
    if cwd.is_empty() {
        return keys;
    }
    keys.insert(path_key(cwd, HOST_IS_WINDOWS));
    for variant in resolve_root_variants(Path::new(cwd), HOST_IS_WINDOWS) {
        keys.insert(variant);
    }
    keys
}

fn check_project_config_skipped(profile: &Path, cwd: &str) -> ResultOf<()> {
    let cwd_keys = folder_variants(cwd);
    if let Some(raw) = read_safe_json(profile, &["state", "project-mcp.json"], MAX_AUX_JSON_BYTES)?
    {
        let obj = require_object(&raw)?;
        require_version(obj, PROJECT_MCP_VERSION)?;
        let folders = obj.get("folders").and_then(Value::as_object).ok_or(HOST)?;
        for (folder, entry) in folders {
            if !cwd_keys.contains(folder) && !cwd_keys.contains(&path_key(folder, HOST_IS_WINDOWS))
            {
                continue;
            }
            let Some(rec) = entry.as_object() else {
                continue;
            };
            let has_skipped_servers = rec
                .get("servers")
                .and_then(Value::as_object)
                .is_some_and(|map| map.values().any(|v| v == &Value::Bool(false)));
            let has_skipped_earlier = rec
                .get("earlier")
                .and_then(Value::as_object)
                .is_some_and(|map| map.values().any(|v| v == &Value::Bool(false)));
            let has_skipped_named = rec
                .get("named")
                .and_then(Value::as_object)
                .and_then(|n| n.get("skip"))
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(Value::is_string));
            if has_skipped_servers || has_skipped_earlier || has_skipped_named {
                return Err(HOST);
            }
        }
    }

    if let Some(raw) = read_safe_json(
        profile,
        &["state", "project-hooks.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        let obj = require_object(&raw)?;
        require_version(obj, PROJECT_HOOKS_VERSION)?;
        let folders = obj.get("folders").and_then(Value::as_object).ok_or(HOST)?;
        for (folder, entry) in folders {
            if !cwd_keys.contains(folder) && !cwd_keys.contains(&path_key(folder, HOST_IS_WINDOWS))
            {
                continue;
            }
            let Some(harnesses) = entry.as_object() else {
                continue;
            };
            let has_skipped = harnesses.values().any(|val| {
                val.as_object()
                    .and_then(|o| o.get("decision"))
                    .and_then(Value::as_str)
                    == Some("skip")
            });
            if has_skipped {
                return Err(HOST);
            }
        }
    }

    Ok(())
}

fn check_agent_plan_limits(profile: &Path, agent_id: &str, now: u64) -> ResultOf<()> {
    let official_disabled = match read_safe_json(
        profile,
        &["state", "agent-providers.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        Some(raw) => {
            let obj = require_object(&raw)?;
            require_version(obj, AGENT_PROVIDERS_VERSION)?;
            let agents = obj.get("agents").and_then(Value::as_object).ok_or(HOST)?;
            agents
                .get(agent_id)
                .and_then(Value::as_object)
                .and_then(|entry| entry.get("officialDisabled"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        }
        None => false,
    };
    if official_disabled {
        return Ok(());
    }
    let Some(raw) = read_safe_json(profile, &["state", "agents.json"], MAX_AUX_JSON_BYTES)? else {
        return Ok(());
    };
    let obj = require_object(&raw)?;
    require_version(obj, AGENTS_VERSION)?;
    let agents = obj.get("agents").and_then(Value::as_object).ok_or(HOST)?;
    let Some(entry) = agents.get(agent_id) else {
        return Ok(());
    };
    let entry_obj = entry.as_object().ok_or(HOST)?;
    let Some(limits) = entry_obj.get("limits").and_then(Value::as_array) else {
        return Ok(());
    };
    for item in limits {
        let limit = item.as_object().ok_or(HOST)?;
        if limit.get("extraUsage").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        match limit.get("resetsAt") {
            None | Some(Value::Null) => {}
            Some(v) => {
                let ts = v.as_f64().ok_or(HOST)?;
                if !ts.is_finite() || ts <= now as f64 {
                    continue;
                }
            }
        }
        let state_reached = limit.get("state").and_then(Value::as_str) == Some("reached");
        let pct_reached = limit
            .get("usedPercent")
            .and_then(Value::as_f64)
            .is_some_and(|p| p.is_finite() && p.round() >= 100.0);
        if state_reached || pct_reached {
            return Err(HOST);
        }
    }
    Ok(())
}

enum PageItem {
    Notice {
        id: String,
        cause: Option<String>,
        dismissed: bool,
        title: String,
    },
    Git,
    Other,
}

fn compute_page_start(conn: &rusqlite::Connection, session_id: &str) -> ResultOf<Option<i64>> {
    let floor_offset = PAGE_LIMIT - 1;
    let (min_turn, max_pos): (Option<i64>, Option<i64>) = {
        let mut stmt = conn
            .prepare(
                "SELECT MIN(turn), MAX(pos) FROM ( \
                   SELECT turn, pos FROM entries \
                   WHERE session_id = ?1 \
                   ORDER BY pos DESC LIMIT ?2 \
                 )",
            )
            .map_err(|_| HOST)?;
        stmt.query_row(params![session_id, PAGE_ENTRIES], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|_| HOST)?
    };
    let (Some(mut from), Some(last)) = (min_turn, max_pos) else {
        return Ok(None);
    };
    if last.saturating_sub(from) > floor_offset {
        let mut stmt = conn
            .prepare(
                "SELECT pos FROM entries \
                 WHERE session_id = ?1 \
                 ORDER BY pos DESC LIMIT 1 OFFSET ?2",
            )
            .map_err(|_| HOST)?;
        let mut rows = stmt
            .query(params![session_id, floor_offset])
            .map_err(|_| HOST)?;
        if let Some(row) = rows.next().map_err(|_| HOST)? {
            let floor: i64 = row.get(0).map_err(|_| HOST)?;
            if floor > from {
                from = floor;
            }
        }
    }
    Ok(Some(from))
}

fn read_thread_controls(
    profile: &Path,
    session_id: &str,
    expected_agent: &str,
    expected_acp: &str,
    any_head_fallback: bool,
) -> ResultOf<Vec<Value>> {
    let db_entry = probe_rel_entry(profile, &["state", "threads.db"])?;
    let wal_entry = probe_rel_entry(profile, &["state", "threads.db-wal"])?;
    let shm_entry = probe_rel_entry(profile, &["state", "threads.db-shm"])?;
    let journal_entry = probe_rel_entry(profile, &["state", "threads.db-journal"])?;
    for sidecar in [&wal_entry, &shm_entry, &journal_entry] {
        if let Some((_, meta)) = sidecar
            && !meta.is_file()
        {
            return Err("host_start_failed");
        }
    }
    let Some((db_path, db_meta)) = db_entry else {
        if wal_entry.is_some() || shm_entry.is_some() || journal_entry.is_some() {
            return Err(HOST);
        }
        return Ok(Vec::new());
    };
    if !db_meta.is_file() {
        return Err("host_start_failed");
    }
    let _guard = open_safe_regular_file(&db_path, &db_meta)?;
    drop(_guard);

    let conn = read_database(&db_path)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| HOST)?;
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", params![], |row| row.get(0))
        .map_err(|_| HOST)?;
    if user_version != THREAD_DB_SCHEMA_VERSION {
        return Err(HOST);
    }

    let head = match conn.query_row(
        "SELECT agent_id, acp_session_id FROM threads WHERE session_id = ?1",
        [session_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ) {
        Ok(head) => head,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(Vec::new()),
        Err(_) => return Err(HOST),
    };
    if head.0 != expected_agent || head.1 != expected_acp {
        if any_head_fallback {
            return Err(HOST);
        }
        return Ok(Vec::new());
    }

    let mut has_json_zstd = false;
    {
        let mut stmt = conn
            .prepare("PRAGMA table_info(entries)")
            .map_err(|_| HOST)?;
        let mut rows = stmt.query(params![]).map_err(|_| HOST)?;
        while let Some(row) = rows.next().map_err(|_| HOST)? {
            let name: String = row.get(1).map_err(|_| HOST)?;
            if name == "json_zstd" {
                has_json_zstd = true;
            }
        }
    }

    let Some(from) = compute_page_start(&conn, session_id)? else {
        return Ok(Vec::new());
    };

    let sql = if has_json_zstd {
        "SELECT kind, json, json_zstd FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 ORDER BY pos ASC"
    } else {
        "SELECT kind, json FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 ORDER BY pos ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| HOST)?;
    let mut rows = stmt.query(params![session_id, from]).map_err(|_| HOST)?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().map_err(|_| HOST)? {
        if items.len() >= MAX_PAGE_SCAN_ROWS {
            return Err(HOST);
        }
        let kind: String = row.get(0).map_err(|_| HOST)?;
        match kind.as_str() {
            "notice" => {
                let raw = read_column(row, 1, has_json_zstd)?;
                let parsed: Value = serde_json::from_str(&raw).map_err(|_| HOST)?;
                let obj = parsed.as_object().ok_or(HOST)?;
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or(HOST)?
                    .to_owned();
                let cause = match obj.get("cause") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err(HOST),
                };
                let dismissed = obj
                    .get("dismissed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let title = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .ok_or(HOST)?
                    .to_owned();
                items.push(PageItem::Notice {
                    id,
                    cause,
                    dismissed,
                    title,
                });
            }
            "project_hooks" => {
                let raw = read_column(row, 1, has_json_zstd)?;
                let parsed: Value = serde_json::from_str(&raw).map_err(|_| HOST)?;
                let obj = parsed.as_object().ok_or(HOST)?;
                match obj.get("decision") {
                    Some(Value::String(s))
                        if matches!(s.as_str(), "use" | "all" | "skip" | "timeout") =>
                    {
                        items.push(PageItem::Other);
                    }
                    // Unsettled (`decision: null`) or unrecognized `project_hooks`
                    // entries must never silently project `pendingHooks: []`; let
                    // Node's snapshot + live-session-controls decide authoritatively.
                    _ => return Err(HOST),
                }
            }
            "git" => items.push(PageItem::Git),
            _ => items.push(PageItem::Other),
        }
    }

    // Mirror `trailingTurnFailedNotice` in `src/shared/thread.ts`.
    let mut trailing_id: Option<&str> = None;
    for item in items.iter().rev() {
        match item {
            PageItem::Git => continue,
            PageItem::Notice {
                id,
                cause,
                dismissed,
                ..
            } => {
                if *dismissed {
                    continue;
                }
                if cause.as_deref() == Some("turn_failed") {
                    trailing_id = Some(id.as_str());
                    break;
                }
                if matches!(
                    cause.as_deref(),
                    Some(
                        "agent_stopped"
                            | "out_of_credit"
                            | "turn_failed"
                            | "protocol_conversion_failed"
                            | "update_resume_blocked"
                    )
                ) {
                    break;
                }
                continue;
            }
            PageItem::Other => break,
        }
    }

    let mut notices = Vec::new();
    for item in &items {
        if notices.len() >= MAX_NOTICES {
            break;
        }
        if let PageItem::Notice {
            id,
            cause,
            dismissed,
            title,
        } = item
            && cause.as_deref() == Some("turn_failed")
            && !*dismissed
            && trailing_id != Some(id.as_str())
        {
            let trimmed = title.trim();
            let label = if trimmed.is_empty() {
                "Turn failed"
            } else {
                trimmed
            };
            notices.push(json!({
                "entryId": sanitize_control_text(id, MAX_ENTRY_ID_CHARS),
                "title": sanitize_control_text(label, 200),
            }));
        }
    }
    Ok(notices)
}

fn build_references(record: &SessionRecord) -> Vec<Value> {
    let Some(prs) = project_session_prs(&record.pull_requests, &record.dismissed_references) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for pr in prs.into_iter().take(MAX_REFERENCES) {
        let Some(url) = pr.get("url").and_then(Value::as_str) else {
            continue;
        };
        let owner = pr.get("owner").and_then(Value::as_str).unwrap_or("");
        let repo = pr.get("repo").and_then(Value::as_str).unwrap_or("");
        let num = pr.get("number").and_then(Value::as_u64).unwrap_or(0);
        let label = if !owner.is_empty() && !repo.is_empty() && num > 0 {
            format!("{owner}/{repo}#{num}")
        } else {
            url.to_owned()
        };
        out.push(json!({
            "url": url,
            "label": sanitize_control_text(&label, 120),
        }));
    }
    out
}

impl Management {
    pub(super) fn read_control_state(
        &self,
        profile: &Path,
        data: &Value,
        sessions: &Handles,
        now: u64,
    ) -> ResultOf<Value> {
        fields(data, &["handle"])?;
        let handle = text(&data["handle"], 64)?;
        let key = match sessions
            .iter()
            .find(|(_, h)| h == handle)
            .map(|(k, _)| k.as_str())
        {
            Some(key) => key,
            None => {
                if self.archived_sessions.values().any(|(_, h)| h == handle) {
                    return Err(RESTRICTED);
                }
                return Err("not_found");
            }
        };

        check_host_pending_state(profile)?;
        check_folder_questions_file(profile)?;

        let store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let by_id: HashMap<&str, &SessionRecord> =
            records.iter().map(|s| (s.id.as_str(), s)).collect();
        if by_id.len() != records.len() {
            return Err(HOST);
        }
        let record = *by_id.get(key).ok_or("not_found")?;
        let row = store.value["sessions"]
            .as_array()
            .ok_or(HOST)?
            .iter()
            .find(|r| r["id"] == key)
            .ok_or("not_found")?;

        if is_archived_session(record, &by_id) {
            return Err(RESTRICTED);
        }
        if !linkable_session(record) || !is_listed_session(record, &by_id) {
            return Err(RESTRICTED);
        }
        // Reject subagents whose ancestor chain includes an unlisted routine/task session.
        if record.origin == SessionOrigin::Subagent {
            let mut cursor = record.parent_id.as_deref();
            let mut seen = HashSet::from([record.id.as_str()]);
            while let Some(pid) = cursor {
                if !seen.insert(pid) {
                    break;
                }
                if let Some(parent) = by_id.get(pid) {
                    if !is_listed_session(parent, &by_id) {
                        return Err(RESTRICTED);
                    }
                    cursor = parent.parent_id.as_deref();
                } else {
                    break;
                }
            }
        }
        if record.has_pending_carry {
            return Err(HOST);
        }

        let cwd = match &record.worktree {
            Some(wt) => wt.cwd.as_deref().unwrap_or(wt.path.as_str()),
            None => record.project_path.as_str(),
        };
        check_project_config_skipped(profile, cwd)?;

        let provider = sanitize_provider_view(row.get("provider"));
        let raw_last_turn = row.get("lastTurn").and_then(Value::as_object);
        let continue_at = if record.last_turn.is_some() {
            raw_last_turn
                .and_then(|lt| lt.get("continuesAt"))
                .and_then(json_safe_nonneg_u64)
                .filter(|&ts| ts > 0)
        } else {
            None
        };
        let is_quota_limit = record.last_turn.as_ref().is_some_and(|lt| {
            lt.reason == "limit"
                || (lt.reason == "failed"
                    && raw_last_turn
                        .and_then(|m| m.get("failureReason"))
                        .and_then(Value::as_str)
                        == Some("usage_limit"))
        });
        let unreadable_worktree = record
            .worktree
            .as_ref()
            .is_some_and(|wt| wt.removed.as_deref() == Some("branch") && wt.path.is_empty());
        let limit_possible = !matches!(
            record.origin,
            SessionOrigin::Subagent | SessionOrigin::BotWork
        ) && provider.is_none()
            && !unreadable_worktree;
        if limit_possible {
            if is_quota_limit {
                return Err(HOST);
            }
            check_agent_plan_limits(profile, &record.agent_id, now)?;
        }

        let raw_acp = row
            .get("acpSessionId")
            .and_then(Value::as_str)
            .ok_or(HOST)?;
        let any_head_fallback = record
            .worktree
            .as_ref()
            .is_some_and(|wt| wt.removed.as_deref() == Some("branch"));
        let notices =
            read_thread_controls(profile, key, &record.agent_id, raw_acp, any_head_fallback)?;
        let references = build_references(record);

        Ok(json!({
            "action": "readControlState",
            "state": {
                "handle": handle,
                "restart": Value::Null,
                "restartHint": false,
                "mcpChanged": [],
                "projectConfigSkipped": Value::Null,
                "provider": provider.unwrap_or(Value::Null),
                "pendingProvider": Value::Null,
                "continueAt": continue_at.map(|ts| json!(ts)).unwrap_or(Value::Null),
                "limitNotice": Value::Null,
                "pendingHooks": [],
                "notices": notices,
                "references": references,
            }
        }))
    }
}
