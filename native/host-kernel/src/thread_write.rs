//! Bounded chunks in the thread worker's existing transaction. The session,
//! blobs, entries, set-aside rows and titles must commit or roll back together.

use napi_derive::napi;
use rusqlite::{Connection, OptionalExtension, Result, params};

#[napi(object, object_to_js = false)]
pub struct NativeThreadEntryWrite {
    pub pos: i64,
    pub id: String,
    pub kind: String,
    pub steered: bool,
    pub json: String,
    pub compress: bool,
    pub json_zstd: Option<napi::bindgen_prelude::Buffer>,
}

pub(crate) fn write_entries(
    conn: &Connection,
    session_id: &str,
    entries: &[NativeThreadEntryWrite],
) -> Result<()> {
    if conn.is_autocommit() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let mut update = conn.prepare_cached(
        "UPDATE entries SET json = ?, json_zstd = ? WHERE session_id = ? AND pos = ? AND entry_id = ?",
    )?;
    let mut previous = conn.prepare_cached(
        "SELECT kind = 'turn_end', turn FROM entries WHERE session_id = ? AND pos < ? \
         ORDER BY pos DESC LIMIT 1",
    )?;
    let mut insert = conn.prepare_cached(
        "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json, json_zstd) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )?;
    let mut inserted = None;
    for row in entries {
        // Only the original id at its original position can be updated. Both
        // kinds of conflict fall through to the table's unique constraints.
        if update.execute(params![
            row.json,
            row.json_zstd.as_deref(),
            session_id,
            row.pos,
            row.id
        ])? != 0
        {
            inserted = None;
            continue;
        }
        // Match opensTurn in threads/model.ts. Only adjacent new positions
        // can reuse a predecessor without consulting previously stored rows.
        let turn = if row.kind == "user" && !row.steered {
            row.pos
        } else {
            let prior = match inserted {
                Some((Some(next), end, turn)) if next == row.pos => Some((end, turn)),
                _ => previous
                    .query_row(params![session_id, row.pos], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?,
            };
            match prior {
                None => row.pos,
                Some((true, _)) if row.kind != "user" => row.pos,
                Some((_, turn)) => turn,
            }
        };
        insert.execute(params![
            session_id,
            row.pos,
            turn,
            row.id,
            row.kind,
            row.json,
            row.json_zstd.as_deref()
        ])?;
        inserted = Some((row.pos.checked_add(1), row.kind == "turn_end", turn));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(pos: i64, kind: &str) -> NativeThreadEntryWrite {
        NativeThreadEntryWrite {
            pos,
            id: format!("id-{pos}"),
            kind: kind.into(),
            steered: false,
            json: "{}".into(),
            compress: false,
            json_zstd: None,
        }
    }

    #[test]
    fn respects_stored_turns_across_gaps_updates_and_chunks() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE entries(session_id TEXT, pos INTEGER, turn INTEGER, entry_id TEXT,
             kind TEXT, json TEXT, json_zstd BLOB, PRIMARY KEY(session_id, pos), UNIQUE(session_id, entry_id))
             WITHOUT ROWID;",
        )
        .unwrap();
        assert!(write_entries(&conn, "s", &[row(1, "user")]).is_err());
        let tx = conn.transaction().unwrap();
        write_entries(&tx, "s", &[row(1, "user"), row(5, "user")]).unwrap();
        write_entries(
            &tx,
            "s",
            &[
                row(2, "agent"),
                row(6, "agent"),
                row(7, "turn_end"),
                row(8, "thought"),
                row(9, "turn_end"),
            ],
        )
        .unwrap();
        let mut steer = row(10, "user");
        steer.steered = true;
        write_entries(&tx, "s", &[row(9, "turn_end"), steer, row(11, "agent")]).unwrap();
        let turns = tx
            .prepare("SELECT turn FROM entries ORDER BY pos")
            .unwrap()
            .query_map([], |r| r.get::<_, i64>(0))
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap();
        assert_eq!(turns, [1, 1, 5, 5, 5, 8, 8, 8, 8]);
        let mut moved = row(12, "user");
        moved.id = "id-1".into();
        assert_eq!(
            write_entries(&tx, "s", &[moved])
                .unwrap_err()
                .sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
    }
}
