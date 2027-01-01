//! Scoped native handler for `Request::Context`, matching
//! `native/desktop/preview/replica.ts::readContext` and `live-client.ts::panel`.

use super::super::*;
use super::readers::{ContextDiskSnapshot, read_context_disk_snapshot};
use super::session::{SessionMeta, load_session_meta};

const CONTEXT_REFRESH_COOLDOWN: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct ContextCache {
    last_read_at: Option<Instant>,
}

fn context_reply(id: usize, epoch: u32, failed: bool) -> Response {
    Response {
        v: VERSION,
        update: Update::Context {
            id,
            epoch: Some(epoch),
            failed,
        },
    }
}

fn is_ready_status(status: Option<&str>) -> bool {
    status.is_none_or(|s| s == "ready")
}

fn build_context_report(snapshot: &ContextDiskSnapshot, context_size: Option<u64>) -> Value {
    let denom = context_size
        .filter(|&s| s > 0)
        .unwrap_or(snapshot.used)
        .max(1) as f64;
    let categories: Vec<Value> = snapshot
        .categories
        .iter()
        .map(|cat| {
            let share = (cat.tokens as f64 / denom).clamp(0.0, 1.0);
            json!({
                "name": cat.name,
                "tokens": cat.tokens,
                "share": share,
                "items": [],
            })
        })
        .collect();
    json!({
        "loading": false,
        "error": false,
        "categories": categories,
    })
}

fn maybe_refresh_thread_info(
    local: &Local,
    path: &Path,
    meta: &SessionMeta,
    id: usize,
    epoch: u32,
    session_id: &str,
) -> Result<Option<Response>, &'static str> {
    let replay = history::open_with_cursor(path, id, u64::from(epoch), session_id)?;
    let mut thread_frame = replay
        .frames
        .into_iter()
        .find(|f| f["op"] == "thread")
        .ok_or("snapshot_failed")?;

    if let Some(info) = thread_frame.get("info").and_then(Value::as_object) {
        if !is_ready_status(info.get("status").and_then(Value::as_str)) {
            return Err("session_busy");
        }
        if info
            .get("usage")
            .and_then(|u| u.get("pending"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            return Err("session_busy");
        }
    }

    // Only emit a metadata-only Update::Thread when the broker knows the exact
    // message count already delivered to the desktop view.
    let &known_len = local.lengths.get(&id).ok_or("session_not_started")?;
    let obj = thread_frame.as_object_mut().ok_or("snapshot_failed")?;
    let info = obj
        .get_mut("info")
        .and_then(Value::as_object_mut)
        .ok_or("snapshot_failed")?;

    // Preserve an existing non-stale stored breakdown if already populated.
    let has_fresh_stored = info
        .get("context")
        .and_then(Value::as_object)
        .is_some_and(|ctx| {
            ctx.get("stale") != Some(&Value::Bool(true))
                && ctx
                    .get("categories")
                    .and_then(Value::as_array)
                    .is_some_and(|cats| !cats.is_empty())
        });
    if has_fresh_stored {
        return Ok(None);
    }

    let snapshot = read_context_disk_snapshot(meta).ok_or("not_found")?;
    let context_size = info.get("contextSize").and_then(Value::as_u64);
    let report = build_context_report(&snapshot, context_size);
    info.insert("context".to_owned(), report);
    if info
        .get("contextUsed")
        .and_then(Value::as_u64)
        .is_none_or(|u| u == 0)
    {
        info.insert("contextUsed".to_owned(), Value::from(snapshot.used));
        if let Some(size) = context_size.filter(|&s| s > 0) {
            let pct = ((snapshot.used as f64 * 100.0) / size as f64)
                .round()
                .clamp(0.0, 100.0) as u64;
            info.insert("contextPercent".to_owned(), Value::from(pct));
        }
    }

    obj.insert("from".to_owned(), Value::from(known_len));
    obj.insert("messages".to_owned(), Value::Array(Vec::new()));
    obj.insert("running".to_owned(), Value::Bool(false));
    obj.insert(
        "more".to_owned(),
        Value::Bool(local.older.contains_key(&id)),
    );
    obj.remove("append");

    serde_json::from_value::<Response>(thread_frame)
        .map(Some)
        .map_err(|_| "snapshot_failed")
}

pub(super) fn handle_context(
    local: &Local,
    path: &Path,
    id: usize,
    epoch: u32,
    session_id: &str,
    cache: &mut ContextCache,
) -> Vec<Response> {
    if local.turns.owns(session_id) {
        return vec![context_reply(id, epoch, true)];
    }
    let Ok(meta) = load_session_meta(path, session_id) else {
        return vec![context_reply(id, epoch, true)];
    };
    if !meta.can_read_live_context() || !is_ready_status(meta.status.as_deref()) {
        return vec![context_reply(id, epoch, true)];
    }

    let now = Instant::now();
    if cache
        .last_read_at
        .is_some_and(|prev| now.saturating_duration_since(prev) < CONTEXT_REFRESH_COOLDOWN)
    {
        return vec![context_reply(id, epoch, false)];
    }

    match maybe_refresh_thread_info(local, path, &meta, id, epoch, session_id) {
        Ok(Some(thread_update)) => {
            cache.last_read_at = Some(now);
            vec![thread_update, context_reply(id, epoch, false)]
        }
        Ok(None) => {
            cache.last_read_at = Some(now);
            vec![context_reply(id, epoch, false)]
        }
        Err(_) => vec![context_reply(id, epoch, true)],
    }
}
