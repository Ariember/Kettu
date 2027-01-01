use super::*;
use crate::desktop::entries::read_column;

const PAGE_ENTRIES: i64 = 60;
const PAGE_LIMIT: i64 = 500;
const MAX_PAGE_SCAN_ROWS: usize = 1_000;
const MAX_NOTICES: usize = 16;
const MAX_REFERENCES: usize = 16;
const MAX_ENTRY_ID_CHARS: usize = 200;
const MAX_URL_CHARS: usize = 500;
const MAX_EXCLUDE_HANDLES: usize = 50;
const MAX_DRAFT_HANDLES: usize = 10_000;
const IDLE_DAY_MS: u64 = 24 * 60 * 60 * 1000;
const RECENTLY_OPENED_MS: u64 = IDLE_DAY_MS;
const LOCAL_DRAFTS: &str = "local";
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

fn project_config_skipped(profile: &Path, cwd: &str) -> ResultOf<Option<Value>> {
    let cwd_keys = folder_variants(cwd);
    let mut mcp_count: usize = 0;
    let mut hooks_skipped = false;

    if let Some(raw) = read_safe_json(profile, &["state", "project-mcp.json"], MAX_AUX_JSON_BYTES)?
    {
        let migrated = migrate_project_mcp(&raw)?;
        let folders = migrated
            .get("folders")
            .and_then(Value::as_object)
            .ok_or(FAILED)?;
        for (folder, entry) in folders {
            if !cwd_keys.contains(folder) && !cwd_keys.contains(&path_key(folder, HOST_IS_WINDOWS))
            {
                continue;
            }
            let Some(rec) = entry.as_object() else {
                continue;
            };
            if let Some(map) = rec.get("servers").and_then(Value::as_object) {
                mcp_count += map.values().filter(|v| *v == &Value::Bool(false)).count();
            }
            if let Some(map) = rec.get("earlier").and_then(Value::as_object) {
                mcp_count += map.values().filter(|v| *v == &Value::Bool(false)).count();
            }
            if let Some(arr) = rec
                .get("named")
                .and_then(Value::as_object)
                .and_then(|n| n.get("skip"))
                .and_then(Value::as_array)
            {
                mcp_count += arr.iter().filter(|v| v.is_string()).count();
            }
        }
    }

    if let Some(raw) = read_safe_json(
        profile,
        &["state", "project-hooks.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        let migrated = migrate_project_hooks(&raw)?;
        let folders = migrated
            .get("folders")
            .and_then(Value::as_object)
            .ok_or(FAILED)?;
        for (folder, entry) in folders {
            if !cwd_keys.contains(folder) && !cwd_keys.contains(&path_key(folder, HOST_IS_WINDOWS))
            {
                continue;
            }
            let Some(harnesses) = entry.as_object() else {
                continue;
            };
            if harnesses.values().any(|val| {
                val.as_object()
                    .and_then(|o| o.get("decision"))
                    .and_then(Value::as_str)
                    == Some("skip")
            }) {
                hooks_skipped = true;
            }
        }
    }

    if mcp_count == 0 && !hooks_skipped {
        Ok(None)
    } else {
        Ok(Some(json!({
            "settings": hooks_skipped,
            "mcpCount": mcp_count,
            "instructions": false,
        })))
    }
}

fn check_agent_plan_limits(profile: &Path, agent_id: &str, now: u64) -> ResultOf<Option<Value>> {
    let official_disabled = match read_safe_json(
        profile,
        &["state", "agent-providers.json"],
        MAX_AUX_JSON_BYTES,
    )? {
        Some(raw) => {
            let obj = require_object(&raw)?;
            require_version(obj, AGENT_PROVIDERS_VERSION)?;
            let agents = obj.get("agents").and_then(Value::as_object).ok_or(FAILED)?;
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
        return Ok(None);
    }
    let Some(raw) = read_safe_json(profile, &["state", "agents.json"], MAX_AUX_JSON_BYTES)? else {
        return Ok(None);
    };
    let obj = require_object(&raw)?;
    require_version(obj, AGENTS_VERSION)?;
    let agents = obj.get("agents").and_then(Value::as_object).ok_or(FAILED)?;
    let Some(entry) = agents.get(agent_id) else {
        return Ok(None);
    };
    let entry_obj = entry.as_object().ok_or(FAILED)?;
    let Some(limits) = entry_obj.get("limits").and_then(Value::as_array) else {
        return Ok(None);
    };
    for item in limits {
        let limit = item.as_object().ok_or(FAILED)?;
        if limit.get("extraUsage").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let resets_at = match limit.get("resetsAt") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let ts = v.as_i64().ok_or(FAILED)?;
                if ts <= now as i64 {
                    continue;
                }
                Some(ts)
            }
        };
        let state_reached = limit.get("state").and_then(Value::as_str) == Some("reached");
        let pct_reached = limit
            .get("usedPercent")
            .and_then(Value::as_f64)
            .is_some_and(|p| p.is_finite() && p.round() >= 100.0);
        if state_reached || pct_reached {
            let window = limit
                .get("window")
                .and_then(Value::as_str)
                .unwrap_or("plan");
            let account = limit.get("account").and_then(Value::as_str).unwrap_or("");
            let name = crate::desktop::agents::catalog::find_harness(harness_of(agent_id))
                .map(|h| h.name)
                .unwrap_or(agent_id);
            return Ok(Some(json!({
                "kind": "stopped",
                "window": sanitize_control_text(window, 64),
                "account": sanitize_control_text(account, 128),
                "agent": sanitize_control_text(name, 64),
                "agentId": agent_id,
                "at": now,
                "resetsAt": resets_at,
                "continuesAt": Value::Null,
                "canSwitch": false,
            })));
        }
    }
    Ok(None)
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
            .map_err(|_| FAILED)?;
        stmt.query_row(params![session_id, PAGE_ENTRIES], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|_| FAILED)?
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
            .map_err(|_| FAILED)?;
        let mut rows = stmt
            .query(params![session_id, floor_offset])
            .map_err(|_| FAILED)?;
        if let Some(row) = rows.next().map_err(|_| FAILED)? {
            let floor: i64 = row.get(0).map_err(|_| FAILED)?;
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
) -> ResultOf<(Vec<Value>, Vec<Value>)> {
    let Some(conn) = db::open_threads_read(profile)? else {
        return Ok((Vec::new(), Vec::new()));
    };

    let head = match conn.query_row(
        "SELECT agent_id, acp_session_id FROM threads WHERE session_id = ?1",
        [session_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ) {
        Ok(head) => head,
        Err(rusqlite::Error::QueryReturnedNoRows) => return Ok((Vec::new(), Vec::new())),
        Err(_) => return Err(FAILED),
    };
    if !any_head_fallback && (head.0 != expected_agent || head.1 != expected_acp) {
        return Ok((Vec::new(), Vec::new()));
    }

    let has_json_zstd = db::entries_has_json_zstd(&conn)?;

    let Some(from) = compute_page_start(&conn, session_id)? else {
        return Ok((Vec::new(), Vec::new()));
    };

    let sql = if has_json_zstd {
        "SELECT kind, json, json_zstd FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 ORDER BY pos ASC"
    } else {
        "SELECT kind, json FROM entries \
         WHERE session_id = ?1 AND pos >= ?2 ORDER BY pos ASC"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| FAILED)?;
    let mut rows = stmt.query(params![session_id, from]).map_err(|_| FAILED)?;
    let mut items = Vec::new();
    let mut pending_hooks = Vec::new();
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        if items.len() >= MAX_PAGE_SCAN_ROWS {
            return Err(FAILED);
        }
        let kind: String = row.get(0).map_err(|_| FAILED)?;
        match kind.as_str() {
            "notice" => {
                let raw = read_column(row, 1, has_json_zstd)?;
                let parsed: Value = serde_json::from_str(&raw).map_err(|_| FAILED)?;
                let obj = parsed.as_object().ok_or(FAILED)?;
                let id = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or(FAILED)?
                    .to_owned();
                let cause = match obj.get("cause") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(_) => return Err(FAILED),
                };
                let dismissed = obj
                    .get("dismissed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let title = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .ok_or(FAILED)?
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
                let parsed: Value = serde_json::from_str(&raw).map_err(|_| FAILED)?;
                let obj = parsed.as_object().ok_or(FAILED)?;
                match obj.get("decision") {
                    Some(Value::String(s))
                        if matches!(s.as_str(), "use" | "all" | "skip" | "timeout") =>
                    {
                        items.push(PageItem::Other);
                    }
                    None | Some(Value::Null) => {
                        let entry_id = obj.get("id").and_then(Value::as_str).ok_or(FAILED)?;
                        let harness = obj
                            .get("harness")
                            .and_then(Value::as_str)
                            .unwrap_or("claude-code");
                        pending_hooks.push(json!({
                            "entryId": sanitize_control_text(entry_id, MAX_ENTRY_ID_CHARS),
                            "harness": sanitize_control_text(harness, 64),
                        }));
                        items.push(PageItem::Other);
                    }
                    _ => return Err(FAILED),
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
    Ok((notices, pending_hooks))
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
            return Err(FAILED);
        }
        let record = *by_id.get(key).ok_or("not_found")?;
        let row = store.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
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

        let cwd = match &record.worktree {
            Some(wt) => wt.cwd.as_deref().unwrap_or(wt.path.as_str()),
            None => record.project_path.as_str(),
        };
        let config_skipped = project_config_skipped(profile, cwd)?;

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
        let limit_notice = if limit_possible {
            let from_agents = check_agent_plan_limits(profile, &record.agent_id, now)?;
            if from_agents.is_some() {
                from_agents
            } else if is_quota_limit {
                let name =
                    crate::desktop::agents::catalog::find_harness(harness_of(&record.agent_id))
                        .map(|h| h.name)
                        .unwrap_or(&record.agent_id);
                Some(json!({
                    "kind": "stopped",
                    "window": "plan",
                    "account": "",
                    "agent": sanitize_control_text(name, 64),
                    "agentId": record.agent_id,
                    "at": record.updated_at,
                    "resetsAt": Value::Null,
                    "continuesAt": continue_at.map(|ts| json!(ts)).unwrap_or(Value::Null),
                    "canSwitch": false,
                }))
            } else {
                None
            }
        } else {
            None
        };

        let raw_acp = row
            .get("acpSessionId")
            .and_then(Value::as_str)
            .ok_or(FAILED)?;
        let any_head_fallback = record
            .worktree
            .as_ref()
            .is_some_and(|wt| wt.removed.as_deref() == Some("branch"));
        let (notices, pending_hooks) =
            read_thread_controls(profile, key, &record.agent_id, raw_acp, any_head_fallback)?;
        let references = build_references(record);

        Ok(json!({
            "action": "readControlState",
            "state": {
                "handle": handle,
                "restart": Value::Null,
                "restartHint": false,
                "mcpChanged": [],
                "projectConfigSkipped": config_skipped.unwrap_or(Value::Null),
                "provider": provider.unwrap_or(Value::Null),
                "pendingProvider": Value::Null,
                "continueAt": continue_at.map(|ts| json!(ts)).unwrap_or(Value::Null),
                "limitNotice": limit_notice.unwrap_or(Value::Null),
                "pendingHooks": pending_hooks,
                "notices": notices,
                "references": references,
            }
        }))
    }

    pub(super) fn control_action(
        &mut self,
        profile: &Path,
        data: &Value,
        sessions: &Handles,
        now: u64,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or(INVALID)?;
        match action {
            "readControlState" => self.read_control_state(profile, data, sessions, now),
            "dismissReference" => self.dismiss_reference(profile, data, sessions),
            "reportDrafts" => self.report_drafts(profile, data, sessions),
            "countInactive" => self.count_inactive(profile, data, now),
            "removeEmpty" => self.remove_empty(profile, data, sessions, now),
            "dismissNotice" => self.dismiss_notice(profile, data, sessions, now),
            "archiveCompletedSubsessions" => {
                self.archive_completed_subsessions(profile, data, sessions, now)
            }
            "takeReturned" => self.take_returned(profile, data, sessions),
            "inspectClose" | "closeSession" | "inspectRestart" | "dismissRestartHint"
            | "cancelContinue" => self.cold_session_control(profile, action, data, sessions),
            _ => Err(UNSUPPORTED),
        }
    }

    fn resolve_active_control_handle<'a>(
        &self,
        handle_val: &'a Value,
        sessions: &'a Handles,
    ) -> ResultOf<(&'a str, &'a str)> {
        let handle = text(handle_val, 64)?;
        if let Some((key, _)) = sessions.iter().find(|(_, h)| h == handle) {
            return Ok((key.as_str(), handle));
        }
        if self.archived_sessions.values().any(|(_, h)| h == handle) {
            return Err(RESTRICTED);
        }
        Err("not_found")
    }

    fn resolve_handle_ids(
        &self,
        handles: &[&str],
        sessions: &Handles,
        active_only: bool,
    ) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for &handle in handles {
            let found = sessions
                .iter()
                .find(|(_, h)| h == handle)
                .map(|(k, _)| k.as_str())
                .or_else(|| {
                    if active_only {
                        None
                    } else {
                        self.archived_sessions
                            .iter()
                            .find(|(_, (_, h))| h == handle)
                            .map(|(k, _)| k.as_str())
                    }
                });
            if let Some(id) = found
                && seen.insert(id)
            {
                out.push(id.to_owned());
            }
        }
        out
    }

    fn dismiss_reference(
        &self,
        profile: &Path,
        data: &Value,
        sessions: &Handles,
    ) -> ResultOf<Value> {
        fields(data, &["handle", "url"])?;
        let (key, handle) = self.resolve_active_control_handle(&data["handle"], sessions)?;
        let raw_url = data["url"]
            .as_str()
            .filter(|s| !s.is_empty() && !has_control_char(s) && utf16_len(s) <= MAX_URL_CHARS)
            .ok_or(INVALID)?;
        let canonical = canonical_github_reference(raw_url).ok_or(INVALID)?;
        let ref_key = github_reference_key(&canonical).ok_or(INVALID)?;

        check_host_pending_state(profile)?;
        let mut store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let by_id: HashMap<&str, &SessionRecord> =
            records.iter().map(|s| (s.id.as_str(), s)).collect();
        if by_id.len() != records.len() {
            return Err(FAILED);
        }
        let &record = by_id.get(key).ok_or("not_found")?;
        if is_archived_session(record, &by_id)
            || !linkable_session(record)
            || !is_listed_session(record, &by_id)
        {
            return Err(RESTRICTED);
        }
        if record.origin != SessionOrigin::User {
            return Err(RESTRICTED);
        }

        let row = store.value["sessions"]
            .as_array_mut()
            .ok_or(FAILED)?
            .iter_mut()
            .find(|r| r["id"] == key)
            .ok_or("not_found")?;
        let mut changed = false;

        let mut dismissed: Vec<String> = row
            .get("dismissedReferences")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let already_dismissed = dismissed
            .iter()
            .any(|item| github_reference_key(item).as_deref() == Some(ref_key.as_str()));
        if !already_dismissed {
            dismissed.push(canonical.clone());
            if dismissed.len() > MAX_DISMISSED_REFERENCES {
                let drop_n = dismissed.len() - MAX_DISMISSED_REFERENCES;
                dismissed.drain(0..drop_n);
            }
            row["dismissedReferences"] = json!(dismissed);
            changed = true;
        }

        if let Some(prs) = row.get("pullRequests").and_then(Value::as_array) {
            let kept: Vec<Value> = prs
                .iter()
                .filter(|item| {
                    item.as_str().and_then(github_reference_key).as_deref()
                        != Some(ref_key.as_str())
                })
                .cloned()
                .collect();
            if kept.len() != prs.len() {
                set_optional(
                    row,
                    "pullRequests",
                    (!kept.is_empty()).then_some(Value::Array(kept)),
                );
                changed = true;
            }
        }

        if changed {
            store.save()?;
        }
        Ok(json!({
            "action": "dismissReference",
            "handle": handle,
            "url": canonical,
        }))
    }

    fn report_drafts(&self, profile: &Path, data: &Value, sessions: &Handles) -> ResultOf<Value> {
        fields(data, &["handles"])?;
        let raw_handles = parse_control_handle_array(&data["handles"], MAX_DRAFT_HANDLES)?;
        let resolved_ids = self.resolve_handle_ids(&raw_handles, sessions, true);
        let drafted: HashSet<&str> = resolved_ids.iter().map(String::as_str).collect();

        check_host_pending_state(profile)?;
        let mut store = Index::sessions(profile)?;
        let _records = parse_sessions_file(&store.value)?;
        let rows = store.value["sessions"].as_array_mut().ok_or(FAILED)?;
        let mut changed = false;

        for row in rows.iter_mut() {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let mut list: Vec<String> = match row.get("draftedOn") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(arr)) => {
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        let s = item.as_str().ok_or(FAILED)?;
                        out.push(s.to_owned());
                    }
                    out
                }
                Some(_) => return Err(FAILED),
            };
            let had_local = list.iter().any(|s| s == LOCAL_DRAFTS);
            let want_local = drafted.contains(id);
            if had_local == want_local {
                continue;
            }
            if want_local {
                list.push(LOCAL_DRAFTS.to_owned());
            } else {
                list.retain(|s| s != LOCAL_DRAFTS);
            }
            set_optional(row, "draftedOn", (!list.is_empty()).then(|| json!(list)));
            changed = true;
        }

        if changed {
            store.save()?;
        }
        Ok(json!({
            "action": "reportDrafts",
            "count": resolved_ids.len(),
        }))
    }

    fn count_inactive(&self, profile: &Path, data: &Value, now: u64) -> ResultOf<Value> {
        fields(data, &["days"])?;
        let days = data["days"]
            .as_u64()
            .filter(|d| matches!(d, 7 | 14 | 30 | 90))
            .ok_or(INVALID)?;
        let idle_ms = days * IDLE_DAY_MS;

        check_host_pending_state(profile)?;
        let store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        let raw_by_id: HashMap<&str, &Value> = store.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
            .iter()
            .filter_map(|r| Some((r["id"].as_str()?, r)))
            .collect();

        let mut count: usize = 0;
        for root in &records {
            if root.archived_at.is_some() || root.parent_id.is_some() {
                continue;
            }
            let root_scratch =
                directory
                    .scratch
                    .is_scratch_record(root, &directory.records, HOST_IS_WINDOWS);
            if !root_scratch
                && projects::owning_project(root, &owners.projects)
                    .is_some_and(|p| p.archived_at.is_some())
            {
                continue;
            }
            if now <= root.updated_at || now - root.updated_at < idle_ms {
                continue;
            }

            let mut family: Vec<&SessionRecord> = vec![root];
            for desc in delete::collect_descendants(&records, &root.id) {
                if !is_archived_session(desc, &directory.records) {
                    family.push(desc);
                }
            }

            let mut held = false;
            for &rec in &family {
                let plain = matches!(rec.origin, SessionOrigin::User | SessionOrigin::Routine)
                    || (rec.origin == SessionOrigin::Subagent && rec.id != root.id);
                if !plain || rec.bot_id.is_some() {
                    held = true;
                    break;
                }
                let raw = raw_by_id.get(rec.id.as_str()).ok_or(FAILED)?;
                let opened = rec.last_viewed_at.unwrap_or(0);
                let restored = raw
                    .get("unarchivedAt")
                    .and_then(json_safe_nonneg_u64)
                    .unwrap_or(0);
                if rec.updated_at == 0 || rec.updated_at.max(opened).max(restored) > now {
                    held = true;
                    break;
                }
                if now.saturating_sub(rec.updated_at.max(restored)) < idle_ms
                    || now.saturating_sub(opened) < RECENTLY_OPENED_MS
                {
                    held = true;
                    break;
                }
                if rec.pinned_at.is_some() {
                    held = true;
                    break;
                }
                if raw
                    .get("draftedOn")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                {
                    held = true;
                    break;
                }
                if !rec.waiting_decisions.is_empty()
                    || (!raw["queue"].is_null()
                        && !raw["queue"].as_array().is_some_and(Vec::is_empty))
                    || (!raw["pendingInterSession"].is_null()
                        && !raw["pendingInterSession"]
                            .as_array()
                            .is_some_and(Vec::is_empty))
                    || !raw["interrupted"].is_null()
                    || !raw["carry"].is_null()
                    || !raw["rewound"].is_null()
                    || raw
                        .get("lastTurn")
                        .and_then(|lt| lt.get("continuesAt"))
                        .is_some_and(|v| !v.is_null())
                {
                    held = true;
                    break;
                }
                if directory.waiting.get(&rec.id).copied().unwrap_or(0) > 0
                    || has_folder_question(profile, &rec.id)?
                {
                    held = true;
                    break;
                }
                let unread = rec.origin != SessionOrigin::Subagent
                    && !directory.muted.contains(&sender_key_of(rec))
                    && (rec.manual_unread
                        || rec.last_viewed_at.is_some_and(|v| rec.updated_at > v));
                let unseen_failed = rec
                    .last_turn
                    .as_ref()
                    .is_some_and(|lt| matches!(lt.reason.as_str(), "failed" | "limit"))
                    && rec.last_viewed_at.is_some_and(|v| rec.updated_at > v);
                if unread || unseen_failed {
                    held = true;
                    break;
                }
                // Live worktrees hold uncommitted workspace state and are excluded from auto-archive.
                if rec.worktree.as_ref().is_some_and(|wt| {
                    !wt.path.is_empty() && !wt.branch.is_empty() && wt.removed.is_none()
                }) {
                    held = true;
                    break;
                }
            }
            if held {
                continue;
            }
            count += 1;
        }

        Ok(json!({
            "action": "countInactive",
            "days": days,
            "count": count,
        }))
    }

    fn remove_empty(
        &mut self,
        profile: &Path,
        data: &Value,
        sessions: &Handles,
        now: u64,
    ) -> ResultOf<Value> {
        fields(data, &["keepHandles"])?;
        let raw_keeps = parse_control_handle_array(&data["keepHandles"], MAX_DRAFT_HANDLES)?;
        let keep_ids = self.resolve_handle_ids(&raw_keeps, sessions, false);
        let keep_set: HashSet<&str> = keep_ids.iter().map(String::as_str).collect();

        check_host_pending_state(profile)?;
        let mut store = Index::sessions(profile)?;
        // Never sweep empty sessions when quarantined or unreadable session rows exist.
        if has_quarantined_sessions(profile, &store.value)? {
            return Ok(json!({
                "action": "removeEmpty",
                "kept": keep_ids.len(),
            }));
        }
        let records = parse_sessions_file(&store.value)?;
        if store
            .value
            .get("emptySessionsRemovedAt")
            .and_then(json_safe_nonneg_u64)
            .is_some()
        {
            return Ok(json!({
                "action": "removeEmpty",
                "kept": keep_ids.len(),
            }));
        }
        let Some(mut threads_conn) = db::open_threads_write(profile)? else {
            return Ok(json!({
                "action": "removeEmpty",
                "kept": keep_ids.len(),
            }));
        };

        let raw_by_id: HashMap<&str, &Value> = store.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
            .iter()
            .filter_map(|r| Some((r["id"].as_str()?, r)))
            .collect();
        let mut children_by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
        for rec in &records {
            if let Some(pid) = rec.parent_id.as_deref()
                && pid != rec.id
            {
                children_by_parent
                    .entry(pid)
                    .or_default()
                    .push(rec.id.as_str());
            }
        }

        let mut empty: HashSet<&str> = HashSet::new();
        for rec in &records {
            if rec.origin != SessionOrigin::User
                || rec.title.is_some()
                || rec.custom_title.is_some()
            {
                continue;
            }
            let raw = raw_by_id.get(rec.id.as_str()).ok_or(FAILED)?;
            let acp = raw["acpSessionId"].as_str().ok_or(FAILED)?;
            if acp.is_empty() {
                continue;
            }
            if !raw["queue"].is_null() && !raw["queue"].as_array().is_some_and(Vec::is_empty) {
                continue;
            }
            if db::is_thread_empty_for_head(&threads_conn, &rec.id, &rec.agent_id, acp)? {
                empty.insert(rec.id.as_str());
            }
        }

        let mut decided: HashMap<&str, bool> = HashMap::new();
        let mut removed: Vec<String> = Vec::new();
        for &id in &empty {
            if is_empty_removable(id, &empty, &keep_set, &children_by_parent, &mut decided) {
                let busy = db::check_thread_row_idle(&threads_conn, id).is_err()
                    || has_folder_question(profile, id)?
                    || crate::desktop::drafts::has_session_draft(profile, id)?;
                if !busy {
                    removed.push(id.to_owned());
                }
            }
        }
        if db::has_sent_attachment_refs(profile, &threads_conn, &removed)? {
            removed.clear();
        }

        let removed_set: HashSet<&str> = removed.iter().map(String::as_str).collect();
        let arr = store.value["sessions"].as_array_mut().ok_or(FAILED)?;
        arr.retain(|row| {
            row["id"]
                .as_str()
                .is_none_or(|id| !removed_set.contains(id))
        });
        for row in arr.iter_mut() {
            if let Some(left) = row.get_mut("leftSubSessions").and_then(Value::as_array_mut) {
                left.retain(|v| v.as_str().is_none_or(|id| !removed_set.contains(id)));
                if left.is_empty() {
                    forget(row, "leftSubSessions");
                }
            }
        }
        store.value["emptySessionsRemovedAt"] = json!(now);
        store.save()?;

        if !removed.is_empty() {
            db::remove_threads(profile, &mut threads_conn, &removed)?;
            for sid in &removed {
                self.archived_sessions.remove(sid);
            }
        }

        Ok(json!({
            "action": "removeEmpty",
            "kept": keep_ids.len(),
        }))
    }

    fn dismiss_notice(
        &self,
        profile: &Path,
        data: &Value,
        sessions: &Handles,
        now: u64,
    ) -> ResultOf<Value> {
        fields(data, &["handle", "entryId"])?;
        let (key, handle) = self.resolve_active_control_handle(&data["handle"], sessions)?;
        let entry_id = text(&data["entryId"], MAX_ENTRY_ID_CHARS)?;

        check_host_pending_state(profile)?;
        let store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let by_id: HashMap<&str, &SessionRecord> =
            records.iter().map(|s| (s.id.as_str(), s)).collect();
        if by_id.len() != records.len() {
            return Err(FAILED);
        }
        let &record = by_id.get(key).ok_or("not_found")?;
        if is_archived_session(record, &by_id)
            || !linkable_session(record)
            || !is_listed_session(record, &by_id)
        {
            return Err(RESTRICTED);
        }
        let row = store.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
            .iter()
            .find(|r| r["id"] == key)
            .ok_or("not_found")?;
        let raw_acp = row["acpSessionId"].as_str().ok_or(FAILED)?;

        let Some(mut conn) = db::open_threads_write(profile)? else {
            return Err("not_found");
        };
        db::dismiss_recovered_notice(&mut conn, key, &record.agent_id, raw_acp, entry_id, now)?;

        Ok(json!({
            "action": "dismissNotice",
            "handle": handle,
            "entryId": entry_id,
        }))
    }

    fn archive_completed_subsessions(
        &mut self,
        profile: &Path,
        data: &Value,
        sessions: &Handles,
        now: u64,
    ) -> ResultOf<Value> {
        fields(data, &["handle", "includeFailed", "excludeHandles"])?;
        let (key, handle) = self.resolve_active_control_handle(&data["handle"], sessions)?;
        let _include_failed = match data.get("includeFailed") {
            None => true,
            Some(v) => v.as_bool().ok_or(INVALID)?,
        };
        let excluded_ids = match data.get("excludeHandles") {
            None => Vec::new(),
            Some(v) => {
                let raw = parse_control_handle_array(v, MAX_EXCLUDE_HANDLES)?;
                self.resolve_handle_ids(&raw, sessions, false)
            }
        };
        let excluded: HashSet<&str> = excluded_ids.iter().map(String::as_str).collect();

        check_host_pending_state(profile)?;
        let mut store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        let &root = directory.records.get(key).ok_or("not_found")?;
        if !linkable_session(root) || !is_listed_session(root, &directory.records) {
            return Err(RESTRICTED);
        }
        if is_archived_session(root, &directory.records) {
            return Ok(json!({
                "action": "archiveCompletedSubsessions",
                "handle": handle,
                "archived": [],
                "skipped": [],
            }));
        }

        let raw_by_id: HashMap<&str, &Value> = store.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
            .iter()
            .filter_map(|r| Some((r["id"].as_str()?, r)))
            .collect();
        let raw_root = raw_by_id.get(key).ok_or("not_found")?;

        let mut children_by_parent: HashMap<&str, Vec<&SessionRecord>> = HashMap::new();
        let mut started_by_root: Vec<&SessionRecord> = Vec::new();
        for rec in &records {
            if let Some(pid) = rec.parent_id.as_deref()
                && pid != rec.id
            {
                children_by_parent.entry(pid).or_default().push(rec);
            }
            if raw_by_id
                .get(rec.id.as_str())
                .and_then(|r| r.get("startedBy"))
                .and_then(Value::as_str)
                == Some(key)
            {
                started_by_root.push(rec);
            }
        }

        let mut visited: HashSet<&str> = HashSet::from([root.id.as_str()]);
        let mut to_archive: Vec<(String, String)> = Vec::new();
        let mut skipped: Vec<Value> = Vec::new();

        collect_archivable_subsessions(
            profile,
            root.id.as_str(),
            true,
            &directory,
            &records,
            &raw_by_id,
            &children_by_parent,
            &started_by_root,
            &excluded,
            &mut visited,
            &mut to_archive,
            &mut skipped,
        )?;

        if !to_archive.is_empty() {
            if !raw_root["pendingInterSession"].is_null()
                || !raw_root["pendingIdleReports"].is_null()
            {
                return Err("session_busy");
            }
            let archive_set: HashSet<&str> = to_archive.iter().map(|(id, _)| id.as_str()).collect();
            let rows = store.value["sessions"].as_array_mut().ok_or(FAILED)?;
            for row in rows.iter_mut() {
                if row["id"]
                    .as_str()
                    .is_some_and(|id| archive_set.contains(id))
                {
                    for k in ["pinnedAt", "pinScope", "autoArchived", "leftSubSessions"] {
                        forget(row, k);
                    }
                    row["archivedAt"] = json!(now);
                }
            }
            store.save()?;

            for (cid, _) in &to_archive {
                if let Some((_, existing_handle)) = sessions.iter().find(|(id, _)| id == cid) {
                    self.archived_sessions
                        .insert(cid.clone(), (now, existing_handle.clone()));
                }
            }
        }

        let archived_wire: Vec<Value> = to_archive
            .into_iter()
            .map(|(id, title)| {
                json!({
                    "id": sanitize_control_text(&id, 128),
                    "title": sanitize_control_text(&title, 200),
                })
            })
            .collect();

        Ok(json!({
            "action": "archiveCompletedSubsessions",
            "handle": handle,
            "archived": archived_wire,
            "skipped": skipped,
        }))
    }

    fn take_returned(&self, profile: &Path, data: &Value, sessions: &Handles) -> ResultOf<Value> {
        fields(data, &["scope", "handle"])?;
        let scope = match data.get("scope") {
            None => "all",
            Some(v) => match v.as_str() {
                Some(s @ ("all" | "draft" | "session")) => s,
                _ => return Err(INVALID),
            },
        };
        let target_session = if scope == "session" {
            Some(
                self.resolve_active_control_handle(&data["handle"], sessions)?
                    .0
                    .to_owned(),
            )
        } else if data.get("handle").is_some() {
            return Err(INVALID);
        } else {
            None
        };

        check_host_pending_state(profile)?;
        let Some(mut raw) =
            read_safe_json(profile, &["state", "returned.json"], MAX_AUX_JSON_BYTES)?
        else {
            return Ok(json!({
                "action": "takeReturned",
                "scope": scope,
                "messages": [],
            }));
        };
        if raw["version"] != 1 {
            return Err(FAILED);
        }
        let all_messages = raw["messages"].as_array().ok_or(FAILED)?;
        if all_messages.is_empty() {
            return Ok(json!({
                "action": "takeReturned",
                "scope": scope,
                "messages": [],
            }));
        }
        let mut taken = Vec::new();
        let mut remaining = Vec::new();
        for msg in all_messages {
            let sid = msg.get("sessionId").and_then(Value::as_str);
            let matches = match scope {
                "all" => true,
                "draft" => sid.is_none(),
                "session" => sid == target_session.as_deref(),
                _ => false,
            };
            if matches {
                taken.push(msg.clone());
            } else {
                remaining.push(msg.clone());
            }
        }
        if !taken.is_empty() {
            raw["messages"] = Value::Array(remaining);
            let bytes = serde_json::to_vec(&raw).map_err(|_| FAILED)?;
            let dir = profile.join("state");
            let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|_| FAILED)?;
            tmp.write_all(&bytes)
                .and_then(|_| tmp.as_file().sync_all())
                .map_err(|_| FAILED)?;
            tmp.persist(dir.join("returned.json")).map_err(|_| FAILED)?;
        }

        Ok(json!({
            "action": "takeReturned",
            "scope": scope,
            "messages": taken,
        }))
    }

    fn cold_session_control(
        &self,
        profile: &Path,
        action: &str,
        data: &Value,
        sessions: &Handles,
    ) -> ResultOf<Value> {
        fields(data, &["handle"])?;
        let (key, handle) = self.resolve_active_control_handle(&data["handle"], sessions)?;
        check_host_pending_state(profile)?;

        let mut store = Index::sessions(profile)?;
        let records = parse_sessions_file(&store.value)?;
        let by_id: HashMap<&str, &SessionRecord> =
            records.iter().map(|s| (s.id.as_str(), s)).collect();
        if by_id.len() != records.len() {
            return Err(FAILED);
        }
        let &record = by_id.get(key).ok_or("not_found")?;
        if is_archived_session(record, &by_id)
            || !linkable_session(record)
            || !is_listed_session(record, &by_id)
        {
            return Err(RESTRICTED);
        }
        if action == "closeSession" && record.origin == SessionOrigin::Subagent {
            return Err(RESTRICTED);
        }

        if action == "dismissRestartHint" {
            return Ok(json!({
                "action": "dismissRestartHint",
                "handle": handle,
            }));
        }
        if action == "cancelContinue" {
            let row = store.value["sessions"]
                .as_array_mut()
                .ok_or(FAILED)?
                .iter_mut()
                .find(|r| r["id"] == key)
                .ok_or("not_found")?;
            let mut changed = false;
            if let Some(lt) = row.get_mut("lastTurn").and_then(Value::as_object_mut)
                && lt.remove("continuesAt").is_some()
            {
                changed = true;
            }
            if row.get("continueAt").is_some() {
                forget(row, "continueAt");
                changed = true;
            }
            if changed {
                store.save()?;
            }
            return Ok(json!({
                "action": "cancelContinue",
                "handle": handle,
            }));
        }

        let raw_by_id: HashMap<&str, &Value> = store.value["sessions"]
            .as_array()
            .ok_or(FAILED)?
            .iter()
            .filter_map(|r| Some((r["id"].as_str()?, r)))
            .collect();

        let waiting = load_waiting_suggestions(profile)?;
        let mut to_check: Vec<&SessionRecord> = vec![record];
        if action == "closeSession" {
            to_check.extend(delete::collect_descendants(&records, key));
        }
        let mut waiting_total: usize = 0;
        let mut busy_turn = false;
        for item in to_check {
            let w = waiting.get(&item.id).copied().unwrap_or(0) + item.waiting_decisions.len();
            waiting_total = waiting_total.saturating_add(w);
            let item_raw = raw_by_id.get(item.id.as_str()).ok_or(FAILED)?;
            let has_busy = w > 0
                || has_folder_question(profile, &item.id)?
                || !item_raw["interrupted"].is_null()
                || (!item_raw["queue"].is_null()
                    && !item_raw["queue"].as_array().is_some_and(Vec::is_empty))
                || (!item_raw["pendingInterSession"].is_null()
                    && !item_raw["pendingInterSession"]
                        .as_array()
                        .is_some_and(Vec::is_empty));
            if has_busy {
                busy_turn = true;
            }
        }

        match action {
            "closeSession" => {
                if busy_turn {
                    return Err("session_busy");
                }
                Ok(json!({
                    "action": "closeSession",
                    "handle": handle,
                }))
            }
            "inspectClose" | "inspectRestart" => Ok(json!({
                "action": action,
                "handle": handle,
                "turn": busy_turn,
                "waiting": waiting_total,
                "tasks": 0,
                "unverified": false,
            })),
            _ => Err(UNSUPPORTED),
        }
    }
}

fn parse_control_handle_array(value: &Value, max: usize) -> ResultOf<Vec<&str>> {
    let arr = value.as_array().filter(|a| a.len() <= max).ok_or(INVALID)?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(text(item, 64)?);
    }
    Ok(out)
}

fn canonical_github_reference(raw: &str) -> Option<String> {
    if let Some((kind, owner, repo, number)) = parse_github_ref_url(raw) {
        let seg = match kind {
            "pull" => "pull",
            "issue" => "issues",
            "stack" => "stacks",
            _ => return None,
        };
        return Some(format!("https://github.com/{owner}/{repo}/{seg}/{number}"));
    }
    let rest = raw
        .strip_prefix("https://")
        .or_else(|| raw.strip_prefix("HTTPS://"))?;
    let (authority, path_and_rest) = rest.split_once('/')?;
    if authority.contains('@') || authority.contains(':') {
        return None;
    }
    if !authority.eq_ignore_ascii_case("github.com")
        && !authority.eq_ignore_ascii_case("www.github.com")
    {
        return None;
    }
    let pathname = path_and_rest.split(['?', '#']).next().unwrap_or("");
    let mut segs = pathname.split('/');
    let owner = segs.next()?;
    let repo = segs.next()?;
    let kind = segs.next()?;
    let num_str = segs.next()?;
    if !matches!(kind, "pull" | "issues" | "stacks") {
        return None;
    }
    if !is_github_login(owner) || !is_github_repo_name(repo) {
        return None;
    }
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let number = num_str.parse::<u64>().ok()?;
    if number == 0 || number > MAX_SAFE_INT {
        return None;
    }
    Some(format!("https://github.com/{owner}/{repo}/{kind}/{number}"))
}

fn is_empty_removable<'a>(
    id: &'a str,
    empty: &HashSet<&'a str>,
    keep: &HashSet<&'a str>,
    children: &HashMap<&'a str, Vec<&'a str>>,
    decided: &mut HashMap<&'a str, bool>,
) -> bool {
    if let Some(&known) = decided.get(id) {
        return known;
    }
    decided.insert(id, false);
    let yes = empty.contains(id)
        && !keep.contains(id)
        && children.get(id).is_none_or(|kids| {
            kids.iter()
                .all(|k| is_empty_removable(k, empty, keep, children, decided))
        });
    decided.insert(id, yes);
    yes
}

#[allow(clippy::too_many_arguments)]
fn collect_archivable_subsessions<'a, 'b>(
    profile: &Path,
    node_id: &str,
    include_started: bool,
    directory: &Directory<'a>,
    records: &'a [SessionRecord],
    raw_by_id: &HashMap<&'b str, &'b Value>,
    children_by_parent: &HashMap<&'a str, Vec<&'a SessionRecord>>,
    started_by_root: &[&'a SessionRecord],
    excluded: &HashSet<&str>,
    visited: &mut HashSet<&'a str>,
    to_archive: &mut Vec<(String, String)>,
    skipped: &mut Vec<Value>,
) -> ResultOf<()> {
    let mut direct: Vec<&'a SessionRecord> = Vec::new();
    let mut seen_direct: HashSet<&'a str> = HashSet::new();
    if let Some(kids) = children_by_parent.get(node_id) {
        for &kid in kids {
            if seen_direct.insert(kid.id.as_str()) {
                direct.push(kid);
            }
        }
    }
    if include_started {
        for &started in started_by_root {
            if seen_direct.insert(started.id.as_str()) {
                direct.push(started);
            }
        }
    }

    for rec in direct {
        if !visited.insert(rec.id.as_str()) {
            continue;
        }
        if is_archived_session(rec, &directory.records) {
            continue;
        }
        if rec.origin == SessionOrigin::Subagent {
            collect_archivable_subsessions(
                profile,
                rec.id.as_str(),
                false,
                directory,
                records,
                raw_by_id,
                children_by_parent,
                started_by_root,
                excluded,
                visited,
                to_archive,
                skipped,
            )?;
            continue;
        }

        let title = rec
            .custom_title
            .clone()
            .or_else(|| rec.title.as_deref().and_then(sanitized_title))
            .unwrap_or_else(|| "Untitled session".to_owned());

        let has_waiting = |item: &SessionRecord| {
            !item.waiting_decisions.is_empty()
                || directory.waiting.get(&item.id).copied().unwrap_or(0) > 0
        };
        let active_descendants: Vec<&SessionRecord> = delete::collect_descendants(records, &rec.id)
            .into_iter()
            .filter(|desc| !is_archived_session(desc, &directory.records))
            .collect();

        let skip_reason: Option<&str> = if excluded.contains(rec.id.as_str()) {
            Some("excluded")
        } else if rec.origin == SessionOrigin::BotMain {
            Some("bot main conversation")
        } else if has_waiting(rec) {
            Some("still running (awaiting_permission)")
        } else if active_descendants
            .iter()
            .any(|desc| excluded.contains(desc.id.as_str()))
        {
            Some("excluded")
        } else if active_descendants
            .iter()
            .any(|desc| desc.origin == SessionOrigin::BotMain)
        {
            Some("bot main conversation")
        } else if active_descendants.iter().any(|desc| has_waiting(desc)) {
            Some("still running (descendant)")
        } else {
            None
        };

        if let Some(reason) = skip_reason {
            skipped.push(json!({
                "id": sanitize_control_text(&rec.id, 128),
                "title": sanitize_control_text(&title, 200),
                "reason": sanitize_control_text(reason, 120),
            }));
            collect_archivable_subsessions(
                profile,
                rec.id.as_str(),
                false,
                directory,
                records,
                raw_by_id,
                children_by_parent,
                started_by_root,
                excluded,
                visited,
                to_archive,
                skipped,
            )?;
            continue;
        }

        // Verify local archive safety across the entire subtree BEFORE any write.
        let mut blocked_reason: Option<&str> = None;
        for item in std::iter::once(rec).chain(active_descendants.iter().copied()) {
            if !matches!(item.origin, SessionOrigin::User | SessionOrigin::Subagent) {
                blocked_reason = Some("restricted");
                break;
            }
            let raw = raw_by_id.get(item.id.as_str()).ok_or(FAILED)?;
            if check_lifecycle(profile, raw).is_err()
                || has_folder_question(profile, &item.id)?
                || !raw["draftedOn"].is_null()
                || crate::desktop::drafts::has_session_draft(profile, &item.id)?
            {
                blocked_reason = Some("still active or has unsent draft");
                break;
            }
        }
        if let Some(reason) = blocked_reason {
            skipped.push(json!({
                "id": sanitize_control_text(&rec.id, 128),
                "title": sanitize_control_text(&title, 200),
                "reason": sanitize_control_text(reason, 120),
            }));
            continue;
        }
        for desc in &active_descendants {
            visited.insert(desc.id.as_str());
        }
        to_archive.push((rec.id.clone(), title));
    }

    Ok(())
}
