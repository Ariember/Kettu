//! The old upstream thread remains untouched until a replacement prompt starts.
use super::*;
use crate::desktop::history::{is_valid_sha256_hex, message_anchor, strip_legacy_bot_context};

fn plain_text(content: &Value) -> ResultOf<String> {
    let parts = content.as_array().ok_or("non_text_content")?;
    let mut text = String::new();
    for (n, part) in parts.iter().enumerate() {
        if part["type"] != "text" || part.get("command").is_some() {
            return Err("non_text_content");
        }
        let raw = part["text"].as_str().ok_or("non_text_content")?;
        if strip_legacy_bot_context(raw) != raw || raw.contains('\0') {
            return Err("non_text_content");
        }
        if n > 0 {
            text.push('\n')
        }
        text.push_str(raw);
    }
    if utf16_len(&text) > MAX_PROMPT_UNITS {
        return Err("text_too_long");
    }
    Ok(text)
}

fn inspect(
    thread: &db::StoredThreadData,
    session: &str,
    anchor: &str,
) -> ResultOf<(usize, String, Option<String>)> {
    let entries = &thread.entries;
    let at = entries
        .iter()
        .position(|e| message_anchor(session, &e.entry_id) == anchor)
        .ok_or("target_unavailable")?;
    let entry = &entries[at].value;
    if entry["kind"] != "user"
        || entry["steered"] == true
        || entry["shown"] == true
        || ["device", "channel", "from", "approval", "kettu"]
            .iter()
            .any(|key| entry.get(*key).is_some())
        || entries[at..].iter().any(|e| e.kind == "takeover")
    {
        return Err("not_editable");
    }
    let text = plain_text(&entry["content"])?;
    if text.is_empty() {
        return Err("non_text_content");
    }
    let previous = entries[..at]
        .iter()
        .rev()
        .take_while(|e| e.kind != "takeover")
        .find(|e| e.kind == "user" && e.value["steered"] != true);
    let reference = if let Some(previous) = previous {
        if thread.agent_id != "codex" {
            return Err("agent_unsupported");
        }
        Some(
            previous.value["agentRef"]
                .as_str()
                .and_then(sanitize_id)
                .ok_or("older_thread")?
                .to_owned(),
        )
    } else {
        None
    };
    Ok((at, text, reference))
}

fn blocking(row: &Value, running: bool) -> Option<&'static str> {
    if !row["parentId"].is_null() {
        Some("subagent")
    } else if !row["interrupted"].is_null() {
        Some("interrupted")
    } else if ["queue", "pendingInterSession"]
        .iter()
        .any(|key| row[*key].as_array().is_some_and(|q| !q.is_empty()))
    {
        Some("queue_pending")
    } else if running || !row["stillRunning"].is_null() || row["waitingBackground"] == true {
        Some("session_busy")
    } else if matches!(row["worktree"]["state"].as_str(), Some("removed" | "gone")) {
        Some("worktree_unavailable")
    } else if !row["rewound"].is_null() && row["rewound"]["native"] != true {
        Some("older_thread")
    } else {
        None
    }
}

fn restore(tx: &rusqlite::Transaction<'_>, session: &str) -> ResultOf<()> {
    let mut stmt = tx
        .prepare("SELECT pos,entry_id,json FROM set_aside WHERE session_id=?1 ORDER BY pos")
        .map_err(|_| FAILED)?;
    let mut rows = stmt.query([session]).map_err(|_| FAILED)?;
    let mut turn = None;
    let mut after_end = false;
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        let pos: i64 = row.get(0).map_err(|_| FAILED)?;
        let id: String = row.get(1).map_err(|_| FAILED)?;
        let raw: String = row.get(2).map_err(|_| FAILED)?;
        let value: Value = serde_json::from_str(&raw).map_err(|_| FAILED)?;
        let kind = value["kind"].as_str().ok_or(FAILED)?;
        if value["id"] != id || pos < 0 {
            return Err("conflict");
        }
        if (kind == "user" && value["steered"] != true) || (after_end && kind != "user") {
            turn = Some(pos)
        }
        after_end = kind == "turn_end";
        tx.execute(
            "INSERT INTO entries(session_id,pos,turn,entry_id,kind,json) VALUES(?1,?2,?3,?4,?5,?6)",
            params![session, pos, turn.ok_or("conflict")?, id, kind, raw],
        )
        .map_err(|_| "conflict")?;
    }
    if turn.is_none() {
        return Err("conflict");
    }
    drop(rows);
    drop(stmt);
    tx.execute("DELETE FROM set_aside WHERE session_id=?1", [session])
        .map_err(|_| FAILED)?;
    Ok(())
}

pub fn rewind(
    profile: &Path,
    session: &str,
    data: &Value,
    running: bool,
    now: u64,
) -> ResultOf<Value> {
    let action = data["action"].as_str().ok_or(INVALID)?;
    match action {
        "status" => fields(data, &[])?,
        "inspect" => fields(data, &["anchor"])?,
        "rewind" => fields(data, &["anchor", "draftText", "confirmed"])?,
        "putBack" => fields(data, &["expectedTurns", "confirmed"])?,
        _ => return Err("unsupported_op"),
    }
    if matches!(action, "rewind" | "putBack") {
        if !data["confirmed"].is_boolean() {
            return Err(INVALID);
        }
        if data["confirmed"] != true {
            return Err(RESTRICTED);
        }
    }
    let mut index = SessionIndex::open(profile, session)?;
    let row = index.row();
    let previous = row["rewound"].clone();
    let turns = previous["turns"].as_u64().unwrap_or_default();
    let block = blocking(row, running);
    if action == "status" {
        return Ok(
            json!({"kind":"status","rewound":(turns>0).then(||json!({"turns":turns})),
            "canPutBack":turns>0 && block.is_none(),"putBackReason":if turns>0{block}else{None}}),
        );
    }
    let anchor = if action == "putBack" {
        if let Some(expected) = data.get("expectedTurns") {
            let count = expected
                .as_u64()
                .filter(|c| (1..=u32::MAX as u64).contains(c))
                .ok_or(INVALID)?;
            if turns != 0 && count != turns {
                return Err("conflict");
            }
        }
        ""
    } else {
        data["anchor"]
            .as_str()
            .filter(|s| is_valid_sha256_hex(s))
            .ok_or(INVALID)?
    };
    let inspect_reply = |reason: Option<&str>| {
        json!({"kind":"inspect","anchor":anchor,"eligible":reason.is_none(),
        "reason":reason,"filesBack":false,"alreadyRewoundTurns":turns})
    };
    if let Some(reason) =
        block.or_else(|| (action != "putBack" && row["noRewind"] == true).then_some("older_thread"))
    {
        if action == "inspect" {
            return Ok(inspect_reply(Some(reason)));
        }
        return Err(
            if matches!(reason, "session_busy" | "queue_pending" | "interrupted") {
                "session_busy"
            } else {
                RESTRICTED
            },
        );
    }
    if action == "putBack" && turns == 0 {
        return Ok(json!({"kind":"putBack","draftText":"","alreadyCleared":true}));
    }
    let mut conn = if action == "inspect" {
        db::open_threads_read(profile)?
    } else {
        db::open_threads_write(profile)?
    }
    .ok_or("not_found")?;
    db::check_thread_row_idle(&conn, session)?;
    let thread = db::read_stored_thread(&conn, session)?.ok_or("not_found")?;
    if row["acpSessionId"] != thread.acp_session_id
        || row["agentId"] != thread.agent_id
        || thread
            .entries
            .iter()
            .any(|e| e.value["id"] != e.entry_id || e.value["kind"] != e.kind)
    {
        return Err("conflict");
    }
    if action == "inspect" {
        return Ok(inspect_reply(inspect(&thread, session, anchor).err()));
    }
    if !db::table_exists(&conn, "set_aside")? {
        return Err(RESTRICTED);
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    let reply = if action == "putBack" {
        let draft = plain_text(&previous["draft"]).map_err(|_| RESTRICTED)?;
        restore(&tx, session)?;
        if !previous["lastTurn"].is_null() {
            row["lastTurn"] = previous["lastTurn"].clone()
        }
        forget(row, "rewound");
        json!({"kind":"putBack","draftText":draft,"alreadyCleared":false})
    } else {
        let draft = data["draftText"].as_str().ok_or(INVALID)?;
        if utf16_len(draft) > MAX_PROMPT_UNITS {
            return Err("text_too_long");
        }
        if draft.contains('\0') || strip_legacy_bot_context(draft) != draft {
            return Err(INVALID);
        }
        let (at, text, reference) =
            inspect(&thread, session, anchor).map_err(|reason| match reason {
                "target_unavailable" => "conflict",
                "text_too_long" => reason,
                _ => RESTRICTED,
            })?;
        let suffix = &thread.entries[at..];
        let count = turns
            .checked_add(
                suffix
                    .iter()
                    .filter(|e| e.kind == "user" && e.value["steered"] != true)
                    .count() as u64,
            )
            .ok_or("conflict")?;
        let first = &suffix[0];
        let mut insert = tx
            .prepare("INSERT INTO set_aside(session_id,pos,entry_id,json) VALUES(?1,?2,?3,?4)")
            .map_err(|_| FAILED)?;
        for entry in suffix {
            insert
                .execute(params![
                    session,
                    entry.pos,
                    entry.entry_id,
                    entry.value.to_string()
                ])
                .map_err(|_| "conflict")?;
        }
        drop(insert);
        let deleted = tx
            .execute(
                "DELETE FROM entries WHERE session_id=?1 AND pos>=?2",
                params![session, first.pos],
            )
            .map_err(|_| FAILED)?;
        if deleted != suffix.len() {
            return Err("conflict");
        }
        let draft = if turns > 0 {
            previous["draft"].clone()
        } else if draft.trim().is_empty() {
            json!([])
        } else {
            json!([{"type":"text","text":draft}])
        };
        let mut saved = json!({"native":true,"turns":count,"entryId":first.entry_id,"draft":draft,
            "used":thread.session_json["usage"]["used"],"point":{"ref":first.value["agentRef"],
            "text":text.lines().next().unwrap_or_default(),"occurrence":1,"isFirst":reference.is_none(),
            "previousForkPoint":reference.map(|r|json!({"ref":r}))}});
        if let Some(last) = previous.get("lastTurn").or_else(|| row.get("lastTurn")) {
            saved["lastTurn"] = last.clone();
            for key in ["continuesAt", "continuesBy", "continuePaused"] {
                forget(&mut saved["lastTurn"], key)
            }
        }
        row["rewound"] = saved;
        forget(row, "lastTurn");
        json!({"kind":"rewound","anchor":anchor,"text":text,"rewoundTurns":count,"turnsAuthoritative":true})
    };
    row["updatedAt"] = json!(now);
    let changed = tx
        .execute(
            "UPDATE threads SET updated_at=?1 WHERE session_id=?2 AND updated_at=?3",
            params![
                (now as i64).max(thread.updated_at.saturating_add(1)),
                session,
                thread.updated_at
            ],
        )
        .map_err(|_| FAILED)?;
    if changed != 1 {
        return Err("conflict");
    }
    index.save()?;
    if tx.commit().is_err() {
        let mut rollback = Index::sessions(profile)?;
        if rollback.value == index.store.value {
            rollback.value = serde_json::from_slice(index.store.original.as_deref().ok_or(FAILED)?)
                .map_err(|_| FAILED)?;
            rollback.save()?;
        }
        return Err(FAILED);
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rewind_does_not_flatten_commands_or_attachments() {
        assert_eq!(
            plain_text(&json!([{"type":"text","text":"one"},{"type":"text","text":"two"}])),
            Ok("one\ntwo".into())
        );
        assert_eq!(
            plain_text(&json!([{"type":"text","text":"run","command":"m"}])),
            Err("non_text_content")
        );
        assert_eq!(
            plain_text(&json!([{"type":"ref"}])),
            Err("non_text_content")
        );
    }
}
