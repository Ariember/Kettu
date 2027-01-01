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
        if harness_of(&thread.agent_id) != "codex" {
            return Err("agent_unsupported");
        }
        if thread.acp_session_id.is_empty() {
            return Err("older_thread");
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
        .any(|key| !row[*key].is_null() && !row[*key].as_array().is_some_and(Vec::is_empty))
    {
        Some("queue_pending")
    } else if row["lastTurn"]["error"] == "auth_required" {
        Some("auth_required")
    } else if running
        || !row["stillRunning"].is_null()
        || row["waitingBackground"] == true
        || (!row["waitingDecisions"].is_null()
            && !row["waitingDecisions"]
                .as_array()
                .is_some_and(Vec::is_empty))
    {
        Some("session_busy")
    } else if !row["worktree"]["removed"].is_null()
        || matches!(row["worktree"]["state"].as_str(), Some("removed" | "gone"))
    {
        Some("worktree_unavailable")
    } else if !row["rewound"].is_null()
        && (row["rewound"]["turns"]
            .as_u64()
            .is_none_or(|v| v == 0 || v > u32::MAX as u64)
            || row["rewound"]["entryId"]
                .as_str()
                .and_then(parse_entry_id)
                .is_none())
    {
        Some("older_thread")
    } else {
        None
    }
}

fn restore(
    tx: &rusqlite::Transaction<'_>,
    session: &str,
    saved: &Value,
    next_pos: i64,
) -> ResultOf<()> {
    let mut stmt = tx
        .prepare("SELECT pos,entry_id,json FROM set_aside WHERE session_id=?1 ORDER BY pos")
        .map_err(|_| FAILED)?;
    let mut rows = stmt.query([session]).map_err(|_| FAILED)?;
    let mut turn = None;
    let mut count = 0u64;
    let mut after_end = false;
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        let pos: i64 = row.get(0).map_err(|_| FAILED)?;
        let id: String = row.get(1).map_err(|_| FAILED)?;
        let raw: String = row.get(2).map_err(|_| FAILED)?;
        let value: Value = serde_json::from_str(&raw).map_err(|_| FAILED)?;
        let kind = value["kind"].as_str().ok_or(FAILED)?;
        if value["id"] != id
            || parse_entry_id(&id).is_none()
            || pos < 0
            || pos >= next_pos
            || (turn.is_none() && (kind != "user" || saved["entryId"] != id))
        {
            return Err("conflict");
        }
        if kind == "user" && value["steered"] != true {
            count += 1;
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
    if turn.is_none() || saved["turns"] != count {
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
    if now > MAX_SAFE_INT {
        return Err(INVALID);
    }
    let mut index = SessionIndex::open(profile, session)?;
    let row = index.row();
    let previous = row["rewound"].clone();
    let turns = previous["turns"].as_u64().unwrap_or_default();
    let block = blocking(row, running || has_folder_question(profile, session)?);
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
    if let Some(reason) = block.or_else(|| {
        (action != "putBack"
            && (row["noRewind"] == true || (turns > 0 && previous["native"] != true)))
            .then_some("older_thread")
    }) {
        if action == "inspect" {
            return Ok(inspect_reply(Some(reason)));
        }
        return Err(if reason == "auth_required" {
            "auth_required"
        } else if matches!(reason, "session_busy" | "queue_pending" | "interrupted") {
            "session_busy"
        } else {
            RESTRICTED
        });
    }
    if action == "putBack" && turns == 0 {
        return Ok(json!({"kind":"putBack","draftText":"","alreadyCleared":true}));
    }
    check_host_pending_state(profile)?;
    let mut conn = if action == "inspect" {
        db::open_threads_read(profile)?
    } else {
        db::open_threads_write(profile)?
    }
    .ok_or("not_found")?;
    let thread = db::read_stored_thread(&conn, session)?.ok_or("not_found")?;
    if let Err(error) = check_edit_thread(row, &thread) {
        if action == "inspect" && error == "session_busy" {
            return Ok(inspect_reply(Some(error)));
        }
        return Err(error);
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
    let mut header = thread.session_json.clone();
    let reply = if action == "putBack" {
        let draft = match plain_text(&previous["draft"]) {
            Ok(text) => text,
            Err(error) => {
                let reason = if error == "text_too_long" {
                    "draft_too_long"
                } else {
                    "non_text_draft"
                };
                return Ok(json!({"kind":"putBackBlocked","reason":reason}));
            }
        };
        restore(&tx, session, &previous, thread.next_pos)?;
        if header["usage"].is_object() && previous["used"].as_u64().is_some() {
            header["usage"]["used"] = previous["used"].clone();
        }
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
            .filter(|value| *value <= u32::MAX as u64)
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
        let line: String = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        let occurrence = thread.entries[..at]
            .iter()
            .rev()
            .take_while(|e| e.kind != "takeover")
            .filter(|e| {
                e.kind == "user"
                    && e.value["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|p| {
                            p["text"]
                                .as_str()
                                .is_some_and(|s| s.contains(line.as_str()))
                        })
                    })
            })
            .count()
            + 1;
        let used = if turns > 0 {
            &previous["used"]
        } else {
            &header["usage"]["used"]
        };
        let mut saved = json!({"native":true,"turns":count,"entryId":first.entry_id,"draft":draft,
            "used":used,"point":{"ref":first.value["agentRef"],
            "text":line,"occurrence":occurrence,"isFirst":reference.is_none(),
            "previousForkPoint":reference.map(|r|json!({"ref":r}))}});
        if header["usage"].is_object() {
            let retained = thread.entries[..at]
                .iter()
                .rev()
                .find(|e| e.kind == "turn_end");
            if let Some(used) = retained.map_or(Some(0), |e| e.value["used"].as_u64()) {
                header["usage"]["used"] = json!(used);
            }
        }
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
    header["context"] = Value::Null;
    forget(&mut header, "suggestion");
    forget(&mut header, "suggestionSkippedReason");
    row["updatedAt"] = json!(now);
    let changed = tx
        .execute(
            "UPDATE threads SET updated_at=?1,session_json=?4 WHERE session_id=?2 AND updated_at=?3",
            params![
                (now as i64).max(thread.updated_at.saturating_add(1)),
                session,
                thread.updated_at,
                header.to_string(),
            ],
        )
        .map_err(|_| FAILED)?;
    if changed != 1 {
        return Err("conflict");
    }
    commit(index, tx)?;
    Ok(reply)
}

fn commit(index: SessionIndex<'_>, tx: rusqlite::Transaction<'_>) -> ResultOf<()> {
    index.save()?;
    if tx.commit().is_err() {
        let mut rollback = Index::sessions(index.store.profile)?;
        if rollback.value == index.store.value {
            rollback.value = serde_json::from_slice(index.store.original.as_deref().ok_or(FAILED)?)
                .map_err(|_| FAILED)?;
            rollback.save()?;
        }
        return Err(FAILED);
    }
    Ok(())
}

impl Writer {
    pub(in super::super) fn accept_rewind(&mut self, upstream: &str, now: u64) -> ResultOf<()> {
        if self.acp_session_id == upstream {
            return Err("conflict");
        }
        let mut index = SessionIndex::open(&self.profile, &self.session_id)?;
        let row = index.row();
        if row["rewound"]["native"] != true
            || row["agentId"] != self.agent
            || row["acpSessionId"] != self.acp_session_id
        {
            return Err("conflict");
        }
        let conn = self.conn.as_mut().ok_or(FAILED)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| FAILED)?;
        let updated = (now as i64).max(self.thread_updated_at.saturating_add(1));
        let switched = tx
            .execute(
                "UPDATE threads SET acp_session_id=?1, updated_at=?2
             WHERE session_id=?3 AND acp_session_id=?4 AND updated_at=?5 AND next_pos=?6",
                params![
                    upstream,
                    updated,
                    self.session_id,
                    self.acp_session_id,
                    self.thread_updated_at,
                    self.next_pos
                ],
            )
            .map_err(|_| FAILED)?;
        if switched != 1
            || tx
                .execute(
                    "DELETE FROM set_aside WHERE session_id=?1",
                    [&self.session_id],
                )
                .map_err(|_| FAILED)?
                == 0
        {
            return Err("conflict");
        }
        row["acpSessionId"] = json!(upstream);
        row["updatedAt"] = json!(now);
        forget(row, "rewound");
        commit(index, tx)?;
        self.acp_session_id = upstream.to_owned();
        self.resume = Some(upstream.to_owned());
        self.rewinding = false;
        self.thread_updated_at = updated;
        Ok(())
    }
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
