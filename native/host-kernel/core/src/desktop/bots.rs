//! Local desktop `"bots"` service and inbound webhook runtime.
//!
//! Operates directly on `<profile>/bots/<id>/bot.json`, `<profile>/bots/<id>/ROLE.md`,
//! `<profile>/memory/bots/<id>/*.md`, `<profile>/state/bot-groups.json`,
//! `<profile>/state/bots.db`, and auxiliary Bot state files using symlink-safe
//! containment and atomic persistence.
//!
//! Projects credential-free `WireBot` and `WireBotRequest` snapshots matching
//! `native/desktop/preview/live-bots.ts`, handles local Bot reads and group /
//! pause / idle / hold / folder operations, and returns explicit domain errors
//! for invalid requests, containment violations, unsupported schema versions,
//! corrupted storage, or operations requiring an unavailable live runtime.

mod groups;
pub mod inbound;
mod project;
mod storage;
mod tools;

pub use tools::tool_summary;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use self::groups::{BotGroupsState, load_bot_groups, save_bot_groups};
use self::project::{
    BotWorkCounts, MAX_LIST_BOTS, MAX_LIST_REQUESTS, PageCursor, StoredBot, StoredBotChat,
    StoredBotRequest, StoredGrantHoldRef, StoredHandoffView, bot_chats, bot_default_chat,
    bot_delivery_waits, chat_cursor, clean_single_line, folder_basename, has_control, is_bot_id,
    is_safe_extra_folder, is_unseen_failure, list_requests, page_of, project_bot,
    project_chat_wire, project_request, same_local_day,
};
use self::storage::{
    LoadedBotDir, check_storage_integrity, is_symlink_or_reparse, load_bot_dir, load_bot_dirs,
    load_bot_requests_page, load_handoff_history, load_requests, load_webhook_today_counts,
    probe_bots_root, read_memory_count, read_role_snapshot, validate_profile_root,
    validate_sessions_index, write_bot_json_atomic,
};

/// Dispatches a local desktop `"bots"` service request.
pub fn service(profile: &Path, data: &Value) -> Result<Value, &'static str> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let tz = TimeZone::system();
    service_at(profile, data, now_ms, &tz)
}

/// Only a verified local Muse or dots Bot may wake the external account service.
pub fn is_external_bot(profile: &Path, bot_id: &str) -> bool {
    if !is_bot_id(bot_id) || validate_profile_root(profile) != Ok(true) {
        return false;
    }
    let Ok(Some(entry)) = load_bot_dir(profile, bot_id) else {
        return false;
    };
    project::parse_stored_bot(&entry.raw_json, bot_id, &[]).is_ok_and(|bot| {
        bot.external
            .is_some_and(|account| matches!(account.provider.as_str(), "muse" | "dots"))
    })
}

pub(crate) fn service_at(
    profile: &Path,
    data: &Value,
    now_ms: i64,
    tz: &TimeZone,
) -> Result<Value, &'static str> {
    let body = data.as_object().ok_or("invalid_request")?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "list" => {
            assert_keys(body, &["action"])?;
            handle_list(profile, now_ms, tz)
        }
        "get" => {
            assert_keys(body, &["action", "botId"])?;
            let bot_id = parse_bot_id_field(body.get("botId"))?;
            handle_get(profile, bot_id, now_ms, tz)
        }
        "groups" => {
            assert_keys(body, &["action"])?;
            handle_groups(profile)
        }
        "createGroup" => {
            assert_keys(body, &["action", "name", "botIds"])?;
            handle_create_group(profile, body)
        }
        "renameGroup" => {
            assert_keys(body, &["action", "id", "name"])?;
            handle_rename_group(profile, body)
        }
        "deleteGroup" => {
            assert_keys(body, &["action", "id"])?;
            handle_delete_group(profile, body)
        }
        "reorderGroups" => {
            assert_keys(body, &["action", "ids"])?;
            handle_reorder_groups(profile, body)
        }
        "setGroup" => {
            assert_keys(body, &["action", "botId", "groupId"])?;
            handle_set_group(profile, body)
        }
        "pin" => {
            assert_keys(body, &["action", "botId", "pinned"])?;
            handle_pin_bot(profile, body, now_ms)
        }
        "pinGroup" => {
            assert_keys(body, &["action", "id", "pinned"])?;
            handle_pin_group(profile, body, now_ms)
        }
        "checkFolder" => {
            assert_keys(body, &["action", "hostId", "path"])?;
            handle_check_folder(body)
        }
        "setPaused" => {
            assert_keys(body, &["action", "botId", "paused"])?;
            handle_set_paused(profile, body, now_ms, tz)
        }
        "dismissIdle" => {
            assert_keys(body, &["action", "botIds"])?;
            handle_dismiss_idle(profile, body, now_ms)
        }
        "grantConfirm" => {
            assert_keys(body, &["action", "botId", "holdId"])?;
            handle_grant_confirm(profile, body, now_ms, tz)
        }
        "listChats" => {
            assert_keys(
                body,
                &[
                    "action",
                    "botId",
                    "archived",
                    "before",
                    "limit",
                    "chatId",
                    "sessionId",
                ],
            )?;
            handle_list_chats(profile, body, now_ms)
        }
        "listRequests" => {
            assert_keys(body, &["action", "botId", "before", "limit"])?;
            handle_list_requests(profile, body)
        }
        "keptWork" => {
            assert_keys(body, &["action", "botId"])?;
            handle_kept_work(profile, body, now_ms)
        }
        _ => Err("unsupported_op"),
    }
}

fn assert_keys(body: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    if body.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("unexpected_field");
    }
    Ok(())
}

fn parse_safe_id(val: Option<&Value>) -> Result<&str, &'static str> {
    let s = val.and_then(Value::as_str).ok_or("invalid_request")?;
    let trimmed = s.trim();
    if trimmed.is_empty()
        || trimmed != s
        || trimmed.encode_utf16().count() > 128
        || has_control(trimmed)
    {
        return Err("invalid_request");
    }
    Ok(trimmed)
}

fn parse_bot_id_field(val: Option<&Value>) -> Result<&str, &'static str> {
    let id = parse_safe_id(val)?;
    if !is_bot_id(id) {
        return Err("not_found");
    }
    Ok(id)
}

fn parse_id_list(val: Option<&Value>, max: usize) -> Result<Vec<String>, &'static str> {
    let arr = val.and_then(Value::as_array).ok_or("invalid_request")?;
    if arr.len() > max {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(parse_safe_id(Some(item))?.to_owned());
    }
    Ok(out)
}

fn parse_page_cursor(val: Option<&Value>) -> Result<Option<PageCursor>, &'static str> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(obj)) => {
            assert_keys(obj, &["at", "id"])?;
            let at = obj
                .get("at")
                .and_then(Value::as_u64)
                .filter(|&n| n <= 9_007_199_254_740_991)
                .ok_or("invalid_request")?;
            let id = parse_safe_id(obj.get("id"))?.to_owned();
            Ok(Some(PageCursor { at, id }))
        }
        Some(_) => Err("invalid_request"),
    }
}

fn parse_page_limit(val: Option<&Value>) -> Result<usize, &'static str> {
    match val {
        None | Some(Value::Null) => Ok(50),
        Some(v) => {
            let n = v.as_u64().ok_or("invalid_request")?;
            if !(1..=100).contains(&n) {
                return Err("invalid_request");
            }
            Ok(n as usize)
        }
    }
}

fn compute_bot_metrics(
    bot: &StoredBot,
    bot_reqs: &[StoredBotRequest],
    webhook_today: usize,
    webhook_queued: usize,
    now_ms: i64,
    tz: &TimeZone,
) -> (usize, BotWorkCounts, Option<i64>, bool, HashSet<String>) {
    let mut today_count = webhook_today;
    let mut counts = BotWorkCounts {
        active: webhook_queued,
        needs_you: 0,
        pending_host: 0,
    };
    let mut last_activity_at = bot.last_work_at.filter(|&t| t > 0);
    let mut work_failed = false;
    let mut needed_chats = HashSet::new();

    for req in bot_reqs {
        let is_today = same_local_day(req.created_at, now_ms, tz);
        if is_today && project::counts_toward_daily_limit(req) {
            today_count = today_count.saturating_add(1);
        }
        if is_unseen_failure(req) {
            work_failed = true;
        }
        if (is_today || is_unseen_failure(req) || !project::is_terminal_status(&req.status))
            && let Some(sid) = req.source_session_id.as_deref()
        {
            needed_chats.insert(sid.to_owned());
        }
        if last_activity_at.is_none_or(|prev| req.updated_at > prev) {
            last_activity_at = Some(req.updated_at);
        }
        if req.archived_at.is_none() && req.superseded_by.is_none() {
            match req.status.as_str() {
                "waiting_user" => {
                    counts.needs_you = counts.needs_you.saturating_add(1);
                    counts.active = counts.active.saturating_add(1);
                }
                "approval_timeout" => {
                    counts.needs_you = counts.needs_you.saturating_add(1);
                }
                "waiting_host" => {
                    counts.pending_host = counts.pending_host.saturating_add(1);
                    counts.active = counts.active.saturating_add(1);
                }
                "received" | "queued" | "running" => {
                    counts.active = counts.active.saturating_add(1);
                }
                _ => {
                    if bot_delivery_waits(req.delivery.as_ref()) {
                        counts.needs_you = counts.needs_you.saturating_add(1);
                    }
                    if req
                        .delivery
                        .as_ref()
                        .is_some_and(|d| d.triaging || d.has_running_step)
                    {
                        counts.active = counts.active.saturating_add(1);
                    }
                }
            }
        }
    }

    (
        today_count,
        counts,
        last_activity_at,
        work_failed,
        needed_chats,
    )
}

fn project_loaded_bot(
    item: &LocalBotRecord,
    bot_reqs: &[StoredBotRequest],
    webhook_today: usize,
    webhook_queued: usize,
    handoff_history: &[StoredHandoffView],
    now_ms: i64,
    tz: &TimeZone,
) -> Option<Value> {
    let (today_count, counts, last_activity_at, work_failed, needed_chats) = compute_bot_metrics(
        &item.bot,
        bot_reqs,
        webhook_today,
        webhook_queued,
        now_ms,
        tz,
    );
    let bot_handoffs = project::handoff_views_for(&item.bot.id, handoff_history, now_ms);
    project_bot(
        &item.bot,
        &item.role_markdown,
        &item.role_hash,
        item.memory_count,
        today_count,
        counts,
        last_activity_at,
        work_failed,
        &needed_chats,
        &bot_handoffs,
        now_ms,
    )
}

fn handle_list(profile: &Path, now_ms: i64, tz: &TimeZone) -> Result<Value, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(empty_list_response(BotGroupsState::default()));
    }

    let bot_groups = load_bot_groups(profile)?;

    if !probe_bots_root(profile)? {
        return Ok(empty_list_response(bot_groups));
    }

    let bot_dirs = load_bot_dirs(profile)?;
    if bot_dirs.is_empty() {
        return Ok(empty_list_response(bot_groups));
    }

    check_storage_integrity(profile)?;
    validate_sessions_index(profile)?;
    let handoff_history = load_handoff_history(profile)?;
    let (webhook_today, webhook_queued) = load_webhook_today_counts(profile, now_ms, tz)?;
    let loaded_records = load_requests(profile, now_ms)?;

    let mut parsed_bots = Vec::with_capacity(bot_dirs.len());
    for entry in &bot_dirs {
        let saved_chats = loaded_records
            .saved_chats
            .get(&entry.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        parsed_bots.push(load_local_bot(profile, entry, saved_chats)?);
    }
    parsed_bots.sort_by_key(|b| b.bot.created_at);

    let mut requests_by_bot: HashMap<String, Vec<StoredBotRequest>> = HashMap::new();
    for req in &loaded_records.requests {
        requests_by_bot
            .entry(req.bot_id.clone())
            .or_default()
            .push(req.clone());
    }

    let mut wire_bots = Vec::new();
    let mut projected_bot_ids = HashSet::new();
    for item in parsed_bots.into_iter().take(MAX_LIST_BOTS) {
        let bot_reqs = requests_by_bot
            .get(&item.bot.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let wh_today = webhook_today.get(&item.bot.id).copied().unwrap_or(0);
        let wh_queued = webhook_queued.get(&item.bot.id).copied().unwrap_or(0);
        if let Some(projected) = project_loaded_bot(
            &item,
            bot_reqs,
            wh_today,
            wh_queued,
            &handoff_history,
            now_ms,
            tz,
        ) {
            projected_bot_ids.insert(item.bot.id);
            wire_bots.push(projected);
        }
    }

    let listed = list_requests(&loaded_records.requests, &loaded_records.tails, now_ms);
    let mut wire_requests = Vec::new();
    for raw_req in listed.requests.into_iter().take(MAX_LIST_REQUESTS) {
        if !projected_bot_ids.contains(&raw_req.bot_id) {
            continue;
        }
        if let Some(projected) = project_request(&raw_req) {
            wire_requests.push(projected);
        }
    }

    let mut requests_before = Map::new();
    for (bot_id, cursor) in listed.older {
        if !projected_bot_ids.contains(&bot_id) {
            continue;
        }
        requests_before.insert(
            bot_id,
            json!({
                "at": cursor.at,
                "id": cursor.id,
            }),
        );
    }

    Ok(json!({
        "action": "list",
        "bots": wire_bots,
        "requests": wire_requests,
        "requestsBefore": Value::Object(requests_before),
        "botGroups": bot_groups.to_wire_json(),
        "botGroupsSupported": true,
    }))
}

fn load_projected_single_bot(
    profile: &Path,
    bot_id: &str,
    now_ms: i64,
    tz: &TimeZone,
) -> Result<Value, &'static str> {
    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let Some(entry) = load_bot_dir(profile, bot_id)? else {
        return Err("not_found");
    };
    check_storage_integrity(profile)?;
    validate_sessions_index(profile)?;
    let handoff_history = load_handoff_history(profile)?;
    let (webhook_today, webhook_queued) = load_webhook_today_counts(profile, now_ms, tz)?;
    let loaded_records = load_requests(profile, now_ms)?;
    let saved_chats = loaded_records
        .saved_chats
        .get(bot_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let item = load_local_bot(profile, &entry, saved_chats)?;
    let bot_reqs: Vec<StoredBotRequest> = loaded_records
        .requests
        .into_iter()
        .filter(|r| r.bot_id == bot_id)
        .collect();
    let wh_today = webhook_today.get(bot_id).copied().unwrap_or(0);
    let wh_queued = webhook_queued.get(bot_id).copied().unwrap_or(0);
    project_loaded_bot(
        &item,
        &bot_reqs,
        wh_today,
        wh_queued,
        &handoff_history,
        now_ms,
        tz,
    )
    .ok_or("not_found")
}

fn handle_get(
    profile: &Path,
    bot_id: &str,
    now_ms: i64,
    tz: &TimeZone,
) -> Result<Value, &'static str> {
    let bot = load_projected_single_bot(profile, bot_id, now_ms, tz)?;
    Ok(json!({
        "action": "get",
        "bot": bot,
    }))
}

fn handle_groups(profile: &Path) -> Result<Value, &'static str> {
    let state = if validate_profile_root(profile)? {
        load_bot_groups(profile)?
    } else {
        BotGroupsState::default()
    };
    Ok(json!({
        "action": "groups",
        "state": state.to_wire_json(),
        "supported": true,
    }))
}

fn handle_create_group(profile: &Path, body: &Map<String, Value>) -> Result<Value, &'static str> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let bot_ids = match body.get("botIds") {
        None => Vec::new(),
        Some(v) => parse_id_list(Some(v), MAX_LIST_BOTS)?,
    };
    let exists = validate_profile_root(profile)?;
    let mut state = if exists {
        load_bot_groups(profile)?
    } else {
        BotGroupsState::default()
    };
    let existing_bots: HashSet<String> = if exists {
        load_bot_dirs(profile)?.into_iter().map(|d| d.id).collect()
    } else {
        HashSet::new()
    };
    let group = state.create_group(name, &bot_ids, &existing_bots)?;
    save_bot_groups(profile, &state)?;
    Ok(json!({
        "action": "createGroup",
        "group": group.to_wire_json(),
        "state": state.to_wire_json(),
    }))
}

fn handle_rename_group(profile: &Path, body: &Map<String, Value>) -> Result<Value, &'static str> {
    let id = parse_safe_id(body.get("id"))?;
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let mut state = load_bot_groups(profile)?;
    let group = state.rename_group(id, name)?;
    save_bot_groups(profile, &state)?;
    Ok(json!({
        "action": "renameGroup",
        "group": group.to_wire_json(),
        "state": state.to_wire_json(),
    }))
}

fn handle_delete_group(profile: &Path, body: &Map<String, Value>) -> Result<Value, &'static str> {
    let id = parse_safe_id(body.get("id"))?;
    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let mut state = load_bot_groups(profile)?;
    state.delete_group(id)?;
    save_bot_groups(profile, &state)?;
    Ok(json!({
        "action": "deleteGroup",
        "id": id,
        "state": state.to_wire_json(),
    }))
}

fn handle_reorder_groups(profile: &Path, body: &Map<String, Value>) -> Result<Value, &'static str> {
    let ids = parse_id_list(body.get("ids"), 100)?;
    let exists = validate_profile_root(profile)?;
    let mut state = if exists {
        load_bot_groups(profile)?
    } else {
        BotGroupsState::default()
    };
    state.reorder_groups(&ids)?;
    save_bot_groups(profile, &state)?;
    let groups_json: Vec<Value> = state.groups.iter().map(|g| g.to_wire_json()).collect();
    Ok(json!({
        "action": "reorderGroups",
        "groups": groups_json,
        "state": state.to_wire_json(),
    }))
}

fn handle_set_group(profile: &Path, body: &Map<String, Value>) -> Result<Value, &'static str> {
    let bot_id = parse_bot_id_field(body.get("botId"))?;
    let group_id = match body.get("groupId") {
        Some(Value::Null) => None,
        Some(v) => Some(parse_safe_id(Some(v))?),
        None => return Err("invalid_request"),
    };
    if !validate_profile_root(profile)? || load_bot_dir(profile, bot_id)?.is_none() {
        return Err("not_found");
    }
    let mut state = load_bot_groups(profile)?;
    state.set_group(bot_id, group_id)?;
    save_bot_groups(profile, &state)?;
    Ok(json!({
        "action": "setGroup",
        "botId": bot_id,
        "groupId": group_id,
        "state": state.to_wire_json(),
    }))
}

fn handle_pin_bot(
    profile: &Path,
    body: &Map<String, Value>,
    now_ms: i64,
) -> Result<Value, &'static str> {
    let bot_id = parse_bot_id_field(body.get("botId"))?;
    let pinned = body
        .get("pinned")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;
    if !validate_profile_root(profile)? || load_bot_dir(profile, bot_id)?.is_none() {
        return Err("not_found");
    }
    let mut state = load_bot_groups(profile)?;
    state.pin_bot(bot_id, pinned, now_ms);
    save_bot_groups(profile, &state)?;
    Ok(json!({
        "action": "pin",
        "botId": bot_id,
        "pinned": pinned,
    }))
}

fn handle_pin_group(
    profile: &Path,
    body: &Map<String, Value>,
    now_ms: i64,
) -> Result<Value, &'static str> {
    let id = parse_safe_id(body.get("id"))?;
    let pinned = body
        .get("pinned")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;
    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let mut state = load_bot_groups(profile)?;
    let group = state.pin_group(id, pinned, now_ms)?;
    save_bot_groups(profile, &state)?;
    Ok(json!({
        "action": "pinGroup",
        "group": group.to_wire_json(),
    }))
}

fn handle_check_folder(body: &Map<String, Value>) -> Result<Value, &'static str> {
    match body.get("hostId") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if !s.trim().is_empty() && !has_control(s) => {
            return Err("unsupported_op");
        }
        Some(_) => return Err("invalid_request"),
    }
    let raw_path = body
        .get("path")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.encode_utf16().count() > 4096 || has_control(trimmed) {
        return Err("invalid_request");
    }
    if !is_safe_extra_folder(trimmed) {
        return Ok(json!({
            "action": "checkFolder",
            "hostId": Value::Null,
            "ok": false,
            "code": "restricted",
        }));
    }
    match fs::symlink_metadata(Path::new(trimmed)) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Ok(json!({
                    "action": "checkFolder",
                    "hostId": Value::Null,
                    "ok": false,
                    "code": "restricted",
                }));
            }
            if !meta.is_dir() {
                return Ok(json!({
                    "action": "checkFolder",
                    "hostId": Value::Null,
                    "ok": false,
                    "code": "not_directory",
                }));
            }
            let name = clean_single_line(&folder_basename(trimmed), 120);
            Ok(json!({
                "action": "checkFolder",
                "hostId": Value::Null,
                "ok": true,
                "path": trimmed,
                "name": name,
            }))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(json!({
            "action": "checkFolder",
            "hostId": Value::Null,
            "ok": false,
            "code": "not_found",
        })),
        Err(_) => Ok(json!({
            "action": "checkFolder",
            "hostId": Value::Null,
            "ok": false,
            "code": "invalid_path",
        })),
    }
}

fn handle_set_paused(
    profile: &Path,
    body: &Map<String, Value>,
    now_ms: i64,
    tz: &TimeZone,
) -> Result<Value, &'static str> {
    let bot_id = parse_bot_id_field(body.get("botId"))?;
    let paused = body
        .get("paused")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;
    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let Some(mut entry) = load_bot_dir(profile, bot_id)? else {
        return Err("not_found");
    };
    let _ = project::parse_stored_bot(&entry.raw_json, &entry.id, &[])?;
    let obj = entry.raw_json.as_object_mut().ok_or("request_failed")?;
    obj.insert("paused".into(), json!(paused));
    obj.insert("updatedAt".into(), json!(now_ms.max(0)));
    write_bot_json_atomic(profile, bot_id, &entry.raw_json)?;
    let bot = load_projected_single_bot(profile, bot_id, now_ms, tz)?;
    Ok(json!({
        "action": "setPaused",
        "bot": bot,
    }))
}

fn handle_dismiss_idle(
    profile: &Path,
    body: &Map<String, Value>,
    now_ms: i64,
) -> Result<Value, &'static str> {
    let bot_ids = parse_id_list(body.get("botIds"), MAX_LIST_BOTS)?;
    if !validate_profile_root(profile)? {
        return Ok(json!({ "action": "dismissIdle", "dismissed": 0 }));
    }
    let mut dismissed = 0usize;
    let mut seen = HashSet::new();
    for bot_id in bot_ids {
        if !is_bot_id(&bot_id) || !seen.insert(bot_id.clone()) {
            continue;
        }
        let Some(mut entry) = load_bot_dir(profile, &bot_id)? else {
            continue;
        };
        if project::parse_stored_bot(&entry.raw_json, &entry.id, &[]).is_err() {
            continue;
        }
        if let Some(obj) = entry.raw_json.as_object_mut() {
            obj.insert("idleDismissedAt".into(), json!(now_ms.max(0)));
            obj.insert("updatedAt".into(), json!(now_ms.max(0)));
            write_bot_json_atomic(profile, &bot_id, &entry.raw_json)?;
            dismissed += 1;
        }
    }
    Ok(json!({
        "action": "dismissIdle",
        "dismissed": dismissed,
    }))
}

fn handle_grant_confirm(
    profile: &Path,
    body: &Map<String, Value>,
    now_ms: i64,
    tz: &TimeZone,
) -> Result<Value, &'static str> {
    let bot_id = parse_bot_id_field(body.get("botId"))?;
    let hold_id = parse_safe_id(body.get("holdId"))?;
    let index: usize = hold_id
        .strip_prefix("h_")
        .and_then(|n| n.parse::<usize>().ok())
        .ok_or("not_found")?;
    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let Some(mut entry) = load_bot_dir(profile, bot_id)? else {
        return Err("not_found");
    };
    let parsed = project::parse_stored_bot(&entry.raw_json, &entry.id, &[])?;
    let target = parsed
        .grant_holds
        .get(index)
        .map(|h| h.target.clone())
        .ok_or("not_found")?;

    let obj = entry.raw_json.as_object_mut().ok_or("request_failed")?;
    if let Some(holds) = obj.get_mut("grantHolds").and_then(Value::as_array_mut) {
        holds.retain(|item| !hold_matches_target(item, &target));
    }
    if let StoredGrantHoldRef::Webhook { ref webhook_id } = target
        && let Some(hooks) = obj.get_mut("webhooks").and_then(Value::as_array_mut)
    {
        for hook in hooks {
            if hook.get("id").and_then(Value::as_str) == Some(webhook_id.as_str())
                && matches!(
                    hook.get("maxLevel").and_then(Value::as_str),
                    Some("write" | "commands")
                )
            {
                hook["maxLevel"] = json!("full");
            }
        }
    }
    obj.insert("updatedAt".into(), json!(now_ms.max(0)));
    write_bot_json_atomic(profile, bot_id, &entry.raw_json)?;
    let bot = load_projected_single_bot(profile, bot_id, now_ms, tz)?;
    Ok(json!({
        "action": "grantConfirm",
        "bot": bot,
    }))
}

fn hold_matches_target(item: &Value, target: &StoredGrantHoldRef) -> bool {
    let Some(o) = item.as_object() else {
        return false;
    };
    match (o.get("kind").and_then(Value::as_str), target) {
        (Some("ssh"), StoredGrantHoldRef::Ssh { server_id }) => {
            o.get("serverId").and_then(Value::as_str) == Some(server_id.as_str())
        }
        (Some("channel"), StoredGrantHoldRef::Channel { channel_key }) => {
            o.get("channelKey").and_then(Value::as_str) == Some(channel_key.as_str())
        }
        (Some("webhook"), StoredGrantHoldRef::Webhook { webhook_id }) => {
            o.get("webhookId").and_then(Value::as_str) == Some(webhook_id.as_str())
        }
        _ => false,
    }
}

fn handle_list_chats(
    profile: &Path,
    body: &Map<String, Value>,
    now_ms: i64,
) -> Result<Value, &'static str> {
    let bot_id = parse_bot_id_field(body.get("botId"))?;
    let archived = match body.get("archived") {
        None => false,
        Some(v) => v.as_bool().ok_or("invalid_request")?,
    };
    let before = parse_page_cursor(body.get("before"))?;
    let limit = parse_page_limit(body.get("limit"))?;
    let chat_id = match body.get("chatId") {
        None => None,
        Some(v) => Some(parse_safe_id(Some(v))?),
    };
    let session_id = match body.get("sessionId") {
        None => None,
        Some(v) => Some(parse_safe_id(Some(v))?),
    };
    if chat_id.is_some() && session_id.is_some() {
        return Err("invalid_request");
    }

    if !validate_profile_root(profile)? {
        return Err("not_found");
    }
    let Some(entry) = load_bot_dir(profile, bot_id)? else {
        return Err("not_found");
    };
    let loaded_records = load_requests(profile, now_ms)?;
    let saved_chats = loaded_records
        .saved_chats
        .get(bot_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let bot = project::parse_stored_bot(&entry.raw_json, &entry.id, saved_chats)?;
    let all_chats = bot_chats(
        &bot.chats,
        bot.main_session_id.as_deref(),
        bot.default_chat_id.as_deref(),
        bot.created_at,
    );
    let default_chat_id = bot_default_chat(
        &all_chats,
        bot.main_session_id.as_deref(),
        bot.default_chat_id.as_deref(),
        bot.created_at,
    )
    .map(|c| c.id);

    let (selected, next_before): (Vec<StoredBotChat>, Option<PageCursor>) =
        if let Some(cid) = chat_id {
            let found = all_chats.into_iter().filter(|c| c.id == cid).collect();
            (found, None)
        } else if let Some(sid) = session_id {
            let found = all_chats
                .into_iter()
                .filter(|c| c.session_id.as_deref() == Some(sid))
                .collect();
            (found, None)
        } else {
            let pool: Vec<StoredBotChat> = all_chats
                .into_iter()
                .filter(|c| c.archived == archived)
                .collect();
            page_of(&pool, chat_cursor, before.as_ref(), limit)
        };

    let wire_chats: Vec<Value> = selected
        .iter()
        .filter_map(|c| project_chat_wire(&bot, c, default_chat_id.as_deref()))
        .collect();

    let mut resp = Map::new();
    resp.insert("action".into(), json!("listChats"));
    resp.insert("botId".into(), json!(bot_id));
    resp.insert("archived".into(), json!(archived));
    resp.insert("chats".into(), Value::Array(wire_chats));
    resp.insert(
        "before".into(),
        next_before.map_or(Value::Null, |c| json!({ "at": c.at, "id": c.id })),
    );
    if let Some(cid) = chat_id {
        resp.insert("chatId".into(), json!(cid));
    }
    if let Some(sid) = session_id {
        resp.insert("sessionId".into(), json!(sid));
    }
    Ok(Value::Object(resp))
}

fn handle_list_requests(profile: &Path, body: &Map<String, Value>) -> Result<Value, &'static str> {
    let bot_id = parse_bot_id_field(body.get("botId"))?;
    let before = parse_page_cursor(body.get("before"))?;
    let limit = parse_page_limit(body.get("limit"))?;
    if !validate_profile_root(profile)? || load_bot_dir(profile, bot_id)?.is_none() {
        return Err("not_found");
    }
    let (items, next_before) = load_bot_requests_page(profile, bot_id, before.as_ref(), limit)?;
    let requests: Vec<Value> = items.iter().filter_map(project_request).collect();
    Ok(json!({
        "action": "listRequests",
        "botId": bot_id,
        "requests": requests,
        "before": next_before.map(|c| json!({ "at": c.at, "id": c.id })),
    }))
}

fn handle_kept_work(
    profile: &Path,
    body: &Map<String, Value>,
    now_ms: i64,
) -> Result<Value, &'static str> {
    let bot_id = parse_bot_id_field(body.get("botId"))?;
    if !validate_profile_root(profile)? || load_bot_dir(profile, bot_id)?.is_none() {
        return Err("not_found");
    }
    let loaded = load_requests(profile, now_ms)?;
    let mut seen_sessions = HashSet::new();
    let mut projects = Vec::new();
    let mut seen_projects = HashSet::new();
    for req in loaded.requests {
        if req.bot_id != bot_id || req.workspace {
            continue;
        }
        let Some(sid) = req.session_id.filter(|s| !s.is_empty()) else {
            continue;
        };
        seen_sessions.insert(sid);
        let name = clean_single_line(&req.project_name, 120);
        if !name.is_empty() && seen_projects.insert(name.clone()) && projects.len() < 50 {
            projects.push(name);
        }
    }
    Ok(json!({
        "action": "keptWork",
        "botId": bot_id,
        "sessions": seen_sessions.len(),
        "projects": projects,
    }))
}

fn empty_list_response(bot_groups: BotGroupsState) -> Value {
    json!({
        "action": "list",
        "bots": [],
        "requests": [],
        "requestsBefore": {},
        "botGroups": bot_groups.to_wire_json(),
        "botGroupsSupported": true,
    })
}

pub(crate) struct LocalBotRecord {
    pub(crate) bot: StoredBot,
    pub(crate) role_markdown: String,
    pub(crate) role_hash: String,
    pub(crate) memory_count: usize,
}

fn load_local_bot(
    profile: &Path,
    entry: &LoadedBotDir,
    saved_chats: &[StoredBotChat],
) -> Result<LocalBotRecord, &'static str> {
    let parsed = project::parse_stored_bot(&entry.raw_json, &entry.id, saved_chats)?;
    let role = read_role_snapshot(profile, &entry.id)?;
    let memory_count = read_memory_count(profile, &entry.id)?;

    Ok(LocalBotRecord {
        bot: parsed,
        role_markdown: role.markdown,
        role_hash: role.hash,
        memory_count,
    })
}
