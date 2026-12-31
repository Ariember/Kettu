use super::*;
use crate::desktop::{entries::read_column, history, memory::Journal};

fn entries(
    conn: &Connection,
    session: &str,
    mut visit: impl FnMut(Value) -> ResultOf<()>,
) -> ResultOf<()> {
    let compressed = db::entries_has_json_zstd(conn)?;
    let columns = if compressed {
        "entry_id,json,json_zstd"
    } else {
        "entry_id,json"
    };
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {columns} FROM entries WHERE session_id=?1 AND kind='memory' ORDER BY pos DESC"
        ))
        .map_err(|_| FAILED)?;
    let mut rows = stmt.query([session]).map_err(|_| FAILED)?;
    while let Some(row) = rows.next().map_err(|_| FAILED)? {
        let entry: Value =
            serde_json::from_str(&read_column(row, 1, compressed)?).map_err(|_| FAILED)?;
        if entry["kind"] != "memory"
            || entry["id"] != row.get::<_, String>(0).map_err(|_| FAILED)?
        {
            return Err(FAILED);
        }
        visit(entry)?;
    }
    Ok(())
}

impl Writer {
    pub fn add_memory(&mut self, mut entry: Value, now: u64) -> ResultOf<Value> {
        if self.phase != TurnPhase::Running || entry["kind"] != "memory" {
            return Err(INVALID);
        }
        if entry["status"] == "proposed" {
            let mut pending = 0;
            entries(self.conn.as_ref().ok_or(FAILED)?, &self.session_id, |e| {
                if e["status"] == "proposed" {
                    pending += 1;
                }
                if pending >= 3 {
                    return Err("full");
                }
                Ok(())
            })?;
        }
        entry["id"] = json!(self.alloc_entry_id());
        entry["after"] = json!(&self.last_agent_entry_id);
        let pos = self.alloc_pos();
        self.stage_entry(pos, entry.clone());
        self.flush_db(now)?;
        Ok(entry)
    }
}

fn current_card(conn: &Connection, session: &str, data: &Value) -> ResultOf<(Value, Value)> {
    let anchor = data["anchor"].as_str().ok_or(INVALID)?;
    let digest = data["digest"].as_str().ok_or(INVALID)?;
    let mut matched = None;
    entries(conn, session, |entry| {
        let id = entry["id"].as_str().ok_or(INVALID)?;
        if history::message_anchor(session, id) == anchor && matched.replace(entry).is_some() {
            return Err("conflict");
        }
        Ok(())
    })?;
    let entry = matched.ok_or("not_found")?;
    let mut wire =
        history::review::project_review_entry(entry.as_object().ok_or(INVALID)?)?.ok_or(INVALID)?;
    let review = wire["info"]["review"].take();
    if review["digest"] != digest {
        return Err("conflict");
    }
    Ok((entry, review))
}

pub fn open_memory(
    profile: &Path,
    projects: &[(String, String)],
    session: &str,
    data: &Value,
) -> ResultOf<Value> {
    if data.as_object().is_none_or(|obj| obj.len() != 4)
        || data["action"] != "botLink"
        || data["target"] != "open_memory"
    {
        return Err(INVALID);
    }
    let _guard = crate::desktop::catalog::session_write_guard()?;
    let conn = db::open_threads_read(profile)?.ok_or("not_found")?;
    let (entry, review) = current_card(&conn, session, data)?;
    if !review["botLinks"].as_array().is_some_and(|links| {
        links.iter().any(|link| {
            link["key"] == "open_memory" && link["kind"] == "memory" && link["clickable"] == true
        })
    }) {
        return Err(RESTRICTED);
    }
    let target = crate::desktop::memory::read::card_target(profile, projects, session, &entry)?;
    Ok(
        json!({"ok":true,"botLink":true,"anchor":data["anchor"],"digest":data["digest"],"openMemory":target}),
    )
}

/// Check scope, current projection and action before consuming the review.
pub fn review_memory(
    profile: &Path,
    projects: &[(String, String)],
    session: &str,
    data: &Value,
    journal: &mut Journal,
) -> ResultOf<Value> {
    let decision = data["decision"].as_str().ok_or(INVALID)?;
    let mut conn = db::open_threads_write(profile)?.ok_or("not_found")?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    if data.as_object().is_none_or(|obj| obj.len() != 4) || data["action"] != "decide" {
        return Err(INVALID);
    }
    let (mut entry, review) = current_card(&tx, session, data)?;
    if !review["actions"]
        .as_array()
        .is_some_and(|a| a.iter().any(|x| x["id"] == decision))
    {
        return Err("conflict");
    }
    let sql = if db::entries_has_json_zstd(&tx)? {
        "UPDATE entries SET json=?1,json_zstd=NULL WHERE session_id=?2 AND entry_id=?3 AND kind='memory'"
    } else {
        "UPDATE entries SET json=?1 WHERE session_id=?2 AND entry_id=?3 AND kind='memory'"
    };
    journal.decide(profile, projects, session, &mut entry, decision)?;
    if tx
        .execute(
            sql,
            params![
                entry.to_string(),
                session,
                entry["id"].as_str().ok_or(FAILED)?
            ],
        )
        .map_err(|_| FAILED)?
        != 1
    {
        return Err(FAILED);
    }
    tx.execute(
        "UPDATE threads SET updated_at=updated_at+1 WHERE session_id=?1",
        [session],
    )
    .map_err(|_| FAILED)?;
    tx.commit().map_err(|_| FAILED)?;
    Ok(entry)
}
