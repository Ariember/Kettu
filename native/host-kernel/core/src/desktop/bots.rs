//! Cold read-only local snapshot service for `bots.list`.
//!
//! Runs synchronously on the broker host thread without starting Node.js, reading
//! `<profile>/bots/<id>/bot.json`, `<profile>/bots/<id>/ROLE.md`,
//! `<profile>/memory/bots/<id>/*.md`, `<profile>/state/bot-groups.json`,
//! `<profile>/state/bots.db`, and auxiliary Bot state files strictly read-only.
//!
//! Profiles with zero Bots return the exact TypeScript-equivalent empty `list`
//! payload. Profiles with local idle Bots project credential-free `WireBot` and
//! `WireBotRequest` snapshots matching `native/desktop/preview/live-bots.ts`.
//! Any non-`list` action, live connection (external Bot, enabled channel or
//! webhook), active/pending Bot work, in-flight handoff, legacy migration,
//! dangling session state, unreadable/corrupt file, or symlink/reparse-point
//! entry fails closed with `Err("needs_host")`.

mod groups;
pub mod inbound;
mod project;
mod storage;
mod tools;

pub use tools::tool_summary;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::tz::TimeZone;
use serde_json::{Map, Value, json};

use self::groups::load_bot_groups;
use self::project::{
    MAX_LIST_BOTS, MAX_LIST_REQUESTS, bot_delivery_waits, is_unseen_failure, list_requests,
    project_bot, project_request, same_local_day,
};
use self::storage::{
    LoadedBotDir, check_fail_closed_runtime_state, load_bot_dirs, load_handoff_history,
    load_requests, probe_bots_root, read_memory_count, read_role_snapshot,
    validate_bot_sessions_state, validate_profile_root,
};

pub(crate) const NEEDS_HOST: &str = "needs_host";

/// Dispatches a local desktop `"bots"` service request in cold Rust mode.
///
/// Only `{"action": "list"}` is answered locally; any extra field returns
/// `Err("unexpected_field")`, malformed envelopes return `Err("invalid_request")`,
/// and all other actions or live/unreconciled states fail closed with
/// `Err("needs_host")`.
pub fn service(profile: &Path, data: &Value) -> Result<Value, &'static str> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let tz = TimeZone::system();
    service_at(profile, data, now_ms, &tz)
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

    if action != "list" {
        return Err(NEEDS_HOST);
    }
    if body.len() != 1 {
        return Err("unexpected_field");
    }

    if !validate_profile_root(profile)? {
        return Ok(empty_list_response(groups::BotGroupsState::default()));
    }

    let bot_groups = load_bot_groups(profile)?;

    if !probe_bots_root(profile)? {
        return Ok(empty_list_response(bot_groups));
    }

    // Load bot directories and check whether any Bot exists before touching
    // heavier state files so normal profiles without Bots stay fast.
    let bot_dirs = load_bot_dirs(profile)?;
    if bot_dirs.is_empty() {
        return Ok(empty_list_response(bot_groups));
    }

    // Fail closed whenever live runtime state, channels, external accounts,
    // running sessions, quarantine files, or in-flight handoffs require Node.
    check_fail_closed_runtime_state(profile)?;
    let handoff_history = load_handoff_history(profile)?;

    // Load requests from `state/bots.db` (and verify consistency with or fall
    // back to `state/bots-requests.json`) plus saved chats from `bots.db`.
    let loaded_records = load_requests(profile, now_ms)?;

    // Parse every Bot config strictly; fail closed if any Bot requires
    // migration, live external state, enabled channels, or enabled webhooks.
    let mut parsed_bots = Vec::with_capacity(bot_dirs.len());
    for entry in &bot_dirs {
        let saved_chats = loaded_records
            .saved_chats
            .get(&entry.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let parsed = parse_cold_bot(profile, entry, saved_chats)?;
        parsed_bots.push(parsed);
    }
    parsed_bots.sort_by_key(|b| b.bot.created_at);

    // Ensure referenced main/chat sessions exist cleanly in `state/sessions.json`
    // and no moved-away Bot work awaits `BotMoves::bringBack()`.
    validate_bot_sessions_state(profile, &parsed_bots)?;

    // Ensure no active/open/triaging request exists that requires live host
    // reconciliation or live permission/delivery handling.
    let mut requests_by_bot: HashMap<String, Vec<project::StoredBotRequest>> = HashMap::new();
    let mut unseen_failure_bots: HashSet<String> = HashSet::new();
    for req in &loaded_records.requests {
        if !project::is_terminal_status(&req.status) {
            return Err(NEEDS_HOST);
        }
        if req.archived_at.is_none() && req.superseded_by.is_none() {
            if let Some(delivery) = req.delivery.as_ref() {
                if delivery.triaging
                    || delivery.has_running_step
                    || bot_delivery_waits(Some(delivery))
                {
                    return Err(NEEDS_HOST);
                }
            }
        }
        if is_unseen_failure(req) {
            unseen_failure_bots.insert(req.bot_id.clone());
        }
        requests_by_bot
            .entry(req.bot_id.clone())
            .or_default()
            .push(req.clone());
    }

    // Project Bots (capped at MAX_LIST_BOTS, matching `live-bots.ts`).
    let mut wire_bots = Vec::new();
    let mut projected_bot_ids = HashSet::new();
    for item in parsed_bots.into_iter().take(MAX_LIST_BOTS) {
        let bot_reqs = requests_by_bot
            .get(&item.bot.id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut today_count = 0usize;
        let mut last_activity_at = item.bot.last_work_at.filter(|&t| t > 0);
        let mut needed_chats = HashSet::new();
        for req in bot_reqs {
            let is_today = same_local_day(req.created_at, now_ms, tz);
            if is_today && project::counts_toward_daily_limit(req) {
                today_count += 1;
            }
            if (is_today || is_unseen_failure(req))
                && let Some(sid) = req.source_session_id.as_deref()
            {
                needed_chats.insert(sid.to_owned());
            }
            if last_activity_at.is_none_or(|prev| req.updated_at > prev) {
                last_activity_at = Some(req.updated_at);
            }
        }
        let work_failed = unseen_failure_bots.contains(&item.bot.id);
        let bot_handoffs = project::handoff_views_for(&item.bot.id, &handoff_history, now_ms);

        if let Some(projected) = project_bot(
            &item.bot,
            &item.role_markdown,
            &item.role_hash,
            item.memory_count,
            today_count,
            last_activity_at,
            work_failed,
            &needed_chats,
            &bot_handoffs,
            now_ms,
        ) {
            projected_bot_ids.insert(item.bot.id.clone());
            wire_bots.push(projected);
        }
    }

    // Apply `RequestLedger::listed(now)` paging and project `WireBotRequest`.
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

fn empty_list_response(bot_groups: groups::BotGroupsState) -> Value {
    json!({
        "action": "list",
        "bots": [],
        "requests": [],
        "requestsBefore": {},
        "botGroups": bot_groups.to_wire_json(),
        "botGroupsSupported": true,
    })
}

pub(crate) struct ColdBotRecord {
    pub(crate) bot: project::StoredBot,
    pub(crate) role_markdown: String,
    pub(crate) role_hash: String,
    pub(crate) memory_count: usize,
}

fn parse_cold_bot(
    profile: &Path,
    entry: &LoadedBotDir,
    saved_chats: &[project::StoredBotChat],
) -> Result<ColdBotRecord, &'static str> {
    let parsed = project::parse_stored_bot(&entry.raw_json, &entry.id, saved_chats)?;

    // External Bots require live ExternalBots connection state (`externalState`).
    if parsed.is_external {
        return Err(NEEDS_HOST);
    }
    // Legacy schema migrations must be persisted by Node `BotManager::loadInternal`.
    if parsed.legacy_topics || parsed.legacy_limits || parsed.legacy_grants {
        return Err(NEEDS_HOST);
    }
    // Cut move awaiting `BotMoves::finishCutMoves()`.
    if parsed.relocated_leaving {
        return Err(NEEDS_HOST);
    }
    // Enabled channels require live `BotChannelManager` connection status and queues.
    if parsed.has_enabled_channel {
        return Err(NEEDS_HOST);
    }
    // Enabled webhooks require live `WebhookConnector` and `webhookSessions` counters.
    if parsed.has_enabled_webhook {
        return Err(NEEDS_HOST);
    }

    let role = read_role_snapshot(profile, &entry.id)?;
    let memory_count = read_memory_count(profile, &entry.id)?;

    Ok(ColdBotRecord {
        bot: parsed,
        role_markdown: role.markdown,
        role_hash: role.hash,
        memory_count,
    })
}
