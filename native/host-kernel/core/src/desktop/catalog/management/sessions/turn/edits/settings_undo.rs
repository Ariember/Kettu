//! Undo a settled settings review using the same fields as change_settings.
use super::*;
use crate::desktop::{entries::read_column, history, settings};

pub const SETTING_FIELDS: &[(&str, &str, &str)] = &[
    ("general", "language", "language"),
    ("general", "send-key", "sendKey"),
    ("general", "running-send", "runningSend"),
    ("general", "restore", "restoreLastSession"),
    ("general", "prompt-suggestions", "promptSuggestions"),
    ("general", "confirm-quit", "confirmQuitWhileRunning"),
    (
        "general",
        "auto-resume-after-update",
        "autoResumeAfterUpdate",
    ),
    ("general", "session-titles", "sessionTitles"),
    ("general", "reply-cards", "replyCards"),
    ("appearance", "color-mode", "theme"),
    ("appearance", "code-ligatures", "codeLigatures"),
    ("appearance", "code-block-wrap", "codeBlockWrap"),
    ("appearance", "code-block-expand", "codeBlockExpand"),
    ("appearance", "conversation-width", "conversationWidth"),
    ("appearance", "ui-size", "uiSize"),
    ("appearance", "text-size", "textSize"),
    ("appearance", "code-size", "codeSize"),
    ("appearance", "zoom", "zoom"),
    ("appearance", "reduce-motion", "reduceMotion"),
    ("appearance", "sidebar-style", "sidebarStyle"),
    ("appearance", "sidebar-hover", "sidebarHover"),
    ("appearance", "sidebar-auto-follow", "sidebarAutoFollow"),
    ("appearance", "sidebar-activity-time", "sidebarActivityTime"),
    ("appearance", "background-motion", "backgroundMotion"),
    ("appearance", "power-saving", "powerSaving"),
    ("appearance", "effort-glow", "effortGlow"),
    ("appearance", "effort-style", "effortStyle"),
    ("appearance", "new-session-glow", "newSessionGlow"),
    ("notifications", "permission", "permission"),
    ("notifications", "turn-ended", "turnEnded"),
    ("notifications", "routines", "routines"),
    ("notifications", "error", "error"),
    ("notifications", "sub-sessions", "subSessions"),
    ("notifications", "bot-work", "botWork"),
    ("notifications", "updates", "updates"),
    ("notifications", "plan-limits", "planLimits"),
    ("notifications", "sound", "sound"),
    ("notifications", "badge", "badge"),
    ("terminal", "font-size", "fontSize"),
    ("terminal", "ctrl-copy-paste", "ctrlCopyPaste"),
    ("browser", "isolate-tabs", "isolateTabs"),
    ("browser", "auto-close-tabs", "autoCloseTabs"),
    ("browser", "idle-detach", "idleDetach"),
    ("git", "fetch", "backgroundFetch"),
    ("git", "new-session-workspace", "newSessionWorkspace"),
];

pub struct SettingsReview {
    pub entry: Value,
    pub stale: bool,
    pub raw: Value,
    pub snapshot: Value,
}

// Do not replay agent supplied paths, nested settings, private fields, or
// partially visible changes. Both directions must pass the patch validator.
pub(crate) fn setting_patches(items: &[Value]) -> ResultOf<(Value, Value)> {
    if items.is_empty() || items.len() > 20 {
        return Err(RESTRICTED);
    }
    let mut before = json!({});
    let mut after = json!({});
    for item in items {
        let (section, key) = item["id"]
            .as_str()
            .and_then(|s| s.split_once('.'))
            .ok_or(INVALID)?;
        let &(_, _, field) = SETTING_FIELDS
            .iter()
            .find(|(s, k, _)| *s == section && *k == key)
            .ok_or(RESTRICTED)?;
        let from = &item["from"]["value"];
        let to = &item["to"]["value"];
        if !item["warning"].is_null()
            || !before[section][field].is_null()
            || from == to
            || ![from, to]
                .iter()
                .all(|v| v.is_boolean() || v.is_number() || v.is_string())
        {
            return Err(RESTRICTED);
        }
        before[section][field] = from.clone();
        after[section][field] = to.clone();
    }
    settings::check_sync_patch(&before)?;
    settings::check_sync_patch(&after)?;
    Ok((before, after))
}

fn matches_patch(current: &Value, patch: &Value) -> bool {
    patch.as_object().is_some_and(|sections| {
        sections.iter().all(|(key, fields)| {
            fields.as_object().is_some_and(|rows| {
                rows.iter()
                    .all(|(field, expected)| &current[key][field] == expected)
            })
        })
    })
}

fn card(
    conn: &Connection,
    session: &str,
    anchor: &str,
    compressed: bool,
) -> ResultOf<Option<Value>> {
    let sql = if compressed {
        "SELECT entry_id,json,json_zstd FROM entries WHERE session_id=?1 AND kind='settings_change'"
    } else {
        "SELECT entry_id,json FROM entries WHERE session_id=?1 AND kind='settings_change'"
    };
    let mut stmt = conn.prepare(sql).map_err(|_| FAILED)?;
    let mut rows = stmt.query([session]).map_err(|_| FAILED)?;
    let mut matched = None;
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        let id = row.get::<_, String>(0).map_err(|_| FAILED)?;
        if history::message_anchor(session, &id) != anchor {
            continue;
        }
        let entry: Value =
            serde_json::from_str(&read_column(row, 1, compressed)?).map_err(|_| "invalid_entry")?;
        if matched.is_some() || entry["kind"] != "settings_change" || entry["id"] != id {
            return Err("conflict");
        }
        matched = Some(entry);
    }
    Ok(matched)
}

/// A missing settings anchor can belong to another kind of review.
pub fn undo_settings(
    profile: &Path,
    session: &str,
    data: &Value,
    revision: u64,
) -> ResultOf<Option<SettingsReview>> {
    if data.as_object().is_none_or(|d| d.len() != 4)
        || data["action"] != "decide"
        || data["decision"] != "undo"
    {
        return Err(INVALID);
    }
    let anchor = data["anchor"].as_str().ok_or(INVALID)?;
    let digest = data["digest"].as_str().ok_or(INVALID)?;
    let _guard = crate::desktop::catalog::session_write_guard()?;
    let mut conn = db::open_threads_write(profile)?.ok_or("not_found")?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    let compressed = db::entries_has_json_zstd(&tx)?;
    let Some(mut entry) = card(&tx, session, anchor, compressed)? else {
        return Ok(None);
    };
    let mut index = SessionIndex::open(profile, session)?;
    let row = index.row();
    if row["origin"] != "user" || !row["parentId"].is_null() || !row["importInfo"].is_null() {
        return Err(RESTRICTED);
    }
    let message =
        history::review::project_review_entry(entry.as_object().ok_or(INVALID)?)?.ok_or(INVALID)?;
    let review = &message["info"]["review"];
    if review["digest"] != digest || review["actions"][0]["id"] != "undo" {
        return Err("conflict");
    }
    let (before, after) = setting_patches(entry["items"].as_array().ok_or(INVALID)?)?;
    let (raw, mut snapshot) = settings::load_settings(profile, false, None)?;
    snapshot["revision"] = json!(revision);
    let stale = !matches_patch(&snapshot, &after);
    entry["outcome"] = if stale {
        json!({"kind":"changed","stale":true})
    } else {
        json!({"kind":"changed","undone":true})
    };
    let sql = if compressed {
        "UPDATE entries SET json=?1,json_zstd=NULL WHERE session_id=?2 AND entry_id=?3 AND kind='settings_change'"
    } else {
        "UPDATE entries SET json=?1 WHERE session_id=?2 AND entry_id=?3 AND kind='settings_change'"
    };
    if tx
        .execute(
            sql,
            params![
                entry.to_string(),
                session,
                entry["id"].as_str().ok_or(INVALID)?
            ],
        )
        .map_err(|_| FAILED)?
        != 1
        || tx
            .execute(
                "UPDATE threads SET updated_at=updated_at+1 WHERE session_id=?1",
                [session],
            )
            .map_err(|_| FAILED)?
            != 1
    {
        return Err("conflict");
    }
    if settings::load_settings(profile, false, None)?.0 != raw {
        return Err("conflict");
    }
    if stale {
        tx.commit().map_err(|_| FAILED)?;
        return Ok(Some(SettingsReview {
            entry,
            stale,
            raw,
            snapshot,
        }));
    }
    let request = json!({"action":"patch","patch":before});
    let (raw, snapshot) = settings::service(profile, &raw, &snapshot, &request, false, None)?
        .1
        .ok_or(FAILED)?;
    if tx.commit().is_err() {
        // The profile owner serializes writes. Never compensate over a newer edit.
        if settings::load_settings(profile, false, None)
            .map(|s| s.0)
            .as_ref()
            != Ok(&raw)
        {
            return Err("rollback_failed");
        }
        let restore = json!({"action":"patch","patch":after});
        settings::service(profile, &raw, &snapshot, &restore, false, None)
            .map_err(|_| "rollback_failed")?;
        return Err(FAILED);
    }
    Ok(Some(SettingsReview {
        entry,
        stale,
        raw,
        snapshot,
    }))
}
