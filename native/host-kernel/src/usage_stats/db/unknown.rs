//! Estimated gateway rows stay in the raw history for gap reconciliation.
//! Only their request count contributes to summaries.
use super::*;

use crate::usage_records::unknown::{Observation, SPIKE_MIN, detect};

const ZERO_OUTPUT_MIN: i64 = 10_000;

fn context(row: &StoredUsageRow) -> f64 {
    row.input as f64 + row.cache_read as f64 + row.cache_write as f64
}

pub(super) fn gap(row: &StoredUsageRow, messages: &[StoredUsageRow], has_unknown: bool) -> bool {
    if row.output == 0
        && (row.input >= ZERO_OUTPUT_MIN || (has_unknown && (row.input > 0 || row.cache_read > 0)))
    {
        return true;
    }
    if !has_unknown || row.input < SPIKE_MIN || row.cache_read != 0 || row.cache_write != 0 {
        return false;
    }
    let model = canonical_model(&row.model);
    let mut any: f64 = 0.0;
    let mut same: f64 = 0.0;
    for known in messages.iter().filter(|msg| !msg.usage_unknown) {
        let tokens = context(known);
        any = any.max(tokens);
        if canonical_model(&known.model) == model {
            same = same.max(tokens);
        }
    }
    let baseline = if same > 0.0 { same } else { any };
    baseline > 0.0 && row.input as f64 > baseline * 2.0
}

pub(super) fn mark_messages(
    conn: &Connection,
    messages: &mut [StoredUsageRow],
    stored: bool,
) -> rusqlite::Result<usize> {
    let flags = detect(messages, |row| Observation {
        model: &row.model,
        at: row.at,
        input: row.input,
        cache_read: row.cache_read,
        cache_write: row.cache_write,
        // Historical rows lack response content and terminal stop reasons.
        unknown: row.usage_unknown || (stored && row.output == 0 && row.input >= ZERO_OUTPUT_MIN),
    });
    let mut changed = 0;
    for (row, flag) in messages.iter_mut().zip(flags) {
        if !flag || row.usage_unknown {
            continue;
        }
        conn.prepare_cached("UPDATE usage SET usage_unknown = 1 WHERE key = ?")?
            .execute([&row.key])?;
        if !stored {
            let mut delta = BucketDelta::from(&*row);
            apply_bucket(conn, &delta, -1)?;
            delta.usage_unknown = true;
            apply_bucket(conn, &delta, 1)?;
        }
        row.usage_unknown = true;
        changed += 1;
    }
    Ok(changed)
}

fn upgrade_group(
    conn: &Connection,
    messages: &mut [StoredUsageRow],
    gaps: &[StoredUsageRow],
) -> rusqlite::Result<bool> {
    let mut changed = mark_messages(conn, messages, true)? > 0;
    let has_unknown = messages.iter().any(|row| row.usage_unknown);
    for row in gaps {
        if !row.usage_unknown && gap(row, messages, has_unknown) {
            conn.prepare_cached("UPDATE usage SET usage_unknown = 1 WHERE key = ?")?
                .execute([&row.key])?;
            changed = true;
        }
    }
    Ok(changed)
}

pub(super) fn upgrade(conn: &Connection) -> rusqlite::Result<()> {
    if !has_column(conn, "usage", "usage_unknown")? {
        conn.execute_batch(
            "ALTER TABLE usage ADD COLUMN usage_unknown INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    if !has_column(conn, "buckets", "unknown_requests")? {
        conn.execute_batch(
            "ALTER TABLE buckets ADD COLUMN unknown_requests INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    let mut affected = HashSet::new();
    {
        let sql = format!(
            "SELECT {SELECT_USAGE_COLS} FROM usage
            WHERE source = 'log' AND key >= 'claude' AND key < 'claudf'
            ORDER BY agent_id, session_id, at, key"
        );
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        let mut messages = Vec::new();
        let mut gaps = Vec::new();
        let mut current: Option<(String, Option<String>)> = None;
        while let Some(raw) = rows.next()? {
            let row = StoredUsageRow::from_row(raw);
            let group = (row.agent_id.clone(), row.session_id.clone());
            if let Some(prev) = current.as_ref()
                && prev != &group
            {
                if upgrade_group(conn, &mut messages, &gaps)? {
                    affected.insert(prev.0.clone());
                }
                messages.clear();
                gaps.clear();
            }
            current = Some(group);
            if row.key.starts_with(GAP_PREFIX) {
                gaps.push(row);
            } else {
                messages.push(row);
            }
        }
        if let Some((agent, _)) = current
            && upgrade_group(conn, &mut messages, &gaps)?
        {
            affected.insert(agent);
        }
    }
    for agent in affected {
        conn.execute(
            "DELETE FROM buckets WHERE source='log' AND agent_id=?",
            [&agent],
        )?;
        let sql =
            format!("SELECT {SELECT_USAGE_COLS} FROM usage WHERE source='log' AND agent_id=?");
        let mut stmt = conn.prepare_cached(&sql)?;
        let mut rows = stmt.query([&agent])?;
        while let Some(raw) = rows.next()? {
            let row = StoredUsageRow::from_row(raw);
            apply_bucket(conn, &BucketDelta::from(&row), 1)?;
        }
    }
    conn.execute_batch(
        "
        DELETE FROM cursors WHERE agent_id = 'claude-code' OR agent_id LIKE 'claude-code~%';
        INSERT OR IGNORE INTO unsettled (session_id, agent_id)
            SELECT session_id, MIN(agent_id) FROM usage
            WHERE session_id IS NOT NULL
            AND (agent_id = 'claude-code' OR agent_id LIKE 'claude-code~%')
            GROUP BY session_id;
    ",
    )
}
