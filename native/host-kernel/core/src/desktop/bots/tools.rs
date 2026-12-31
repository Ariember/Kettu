//! Public local configuration only. The UI snapshot also joins work, saved
//! conversations, memory, roles and delivery state, which are outside this grant.
use super::*;

const RESTRICTED: &str = "operation_restricted";

fn check_caller(profile: &Path, session: &str) -> Result<(), &'static str> {
    let index = storage::read_safe_json(profile, &["state", "sessions.json"], 32 * 1024 * 1024)?
        .ok_or(RESTRICTED)?;
    let mut matches = index["sessions"]
        .as_array()
        .ok_or(RESTRICTED)?
        .iter()
        .filter(|item| item["id"] == session);
    let row = matches.next().ok_or(RESTRICTED)?;
    if index["version"] != 1
        || session.is_empty()
        || matches.next().is_some()
        || row["origin"] != "user"
        || [
            "startedBy",
            "remoteStartedBy",
            "parentId",
            "side",
            "bot",
            "botTools",
            "task",
            "routine",
            "archivedAt",
        ]
        .iter()
        .any(|key| !row[*key].is_null())
    {
        return Err(RESTRICTED);
    }
    Ok(())
}

fn summary(entry: LoadedBotDir, detail: bool) -> Result<Option<(i64, Value)>, &'static str> {
    let raw = entry.raw_json;
    if !raw["collab"].is_null() && !raw["collab"].is_object()
        || raw["collab"]
            .get("private")
            .is_some_and(|v| v.as_bool() != Some(false))
        || !raw["external"].is_null()
        || !raw["relocatedTo"].is_null()
    {
        return Ok(None);
    }
    // Do not pass chats, channel configuration, grants or free-form instructions
    // into the projection. Normalize only the public fields through the UI parser.
    let mut selected = json!({});
    for field in [
        "id",
        "name",
        "handle",
        "agentId",
        "model",
        "effort",
        "createdAt",
        "paused",
        "limits",
        "limitsVersion",
        "showWorkInProjects",
    ] {
        if let Some(v) = raw.get(field) {
            selected[field] = v.clone();
        }
    }
    let bot = project::parse_stored_bot(&selected, &entry.id, &[])?;
    if bot.is_external {
        return Ok(None);
    }
    let mut record = json!({"id":bot.id,"handle":bot.handle,"name":bot.name,
        "model":bot.model,"effort":bot.effort,"paused":bot.paused});
    if detail {
        record["agent"] = json!(bot.agent_id);
        record["showWorkInProjects"] = json!(bot.show_work_in_projects);
        if !bot.legacy_limits {
            let l = bot.limits;
            record["limits"] = json!({"maxConcurrent":l.max_concurrent, "maxDaily":l.max_daily,
                "timeLimitMinutes":l.time_limit_minutes, "inactivityLimitMinutes":l.inactivity_limit_minutes});
        }
    } else {
        record["agentId"] = json!(bot.agent_id);
    }
    if record
        .as_object()
        .unwrap()
        .values()
        .filter_map(Value::as_str)
        .any(|s| s.len() > 512 || s.chars().any(char::is_control))
    {
        return Err(NEEDS_HOST);
    }
    Ok(Some((bot.created_at, record)))
}

/// For a live, full-access interactive user grant already verified by the broker.
pub fn tool_summary(
    profile: &Path,
    session: &str,
    reference: Option<&str>,
) -> Result<Value, &'static str> {
    if !validate_profile_root(profile)? {
        return Err(RESTRICTED);
    }
    check_caller(profile, session)?;
    let mut rows = vec![];
    for entry in load_bot_dirs(profile)? {
        if let Some(record) = summary(entry, reference.is_some())? {
            rows.push(record);
        }
    }
    if let Some(reference) = reference {
        let clean = reference
            .trim()
            .strip_prefix('@')
            .unwrap_or(reference.trim());
        if !project::is_bot_handle(&clean.to_ascii_lowercase()) {
            return Err("invalid_request");
        }
        let mut matching = rows.into_iter().filter(|(_, row)| {
            row["id"] == clean
                || row["handle"]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(clean))
        });
        let (_, bot) = matching.next().ok_or("not_found")?;
        if matching.next().is_some() {
            return Err("conflict");
        }
        return Ok(json!({"scope":"local","summaryOnly":true,"bot":bot}));
    }
    if rows.len() > MAX_LIST_BOTS {
        return Err(NEEDS_HOST);
    }
    rows.sort_by_key(|(created, _)| *created);
    let bots: Vec<_> = rows.into_iter().map(|(_, row)| row).collect();
    Ok(json!({"scope":"local","summaryOnly":true,"bots":bots}))
}
