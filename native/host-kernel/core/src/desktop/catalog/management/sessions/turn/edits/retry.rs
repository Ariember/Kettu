//! Retry the current failed turn only. Never replay a tool-bearing prompt after
//! the agent has already started work.
use super::*;
use crate::desktop::{history, runtime::attachments, thread_media};

const CONTINUE: &str = "The previous turn failed before finishing. Continue the work from where you left off without repeating completed work.";
const AFTER_LIMIT: &str = "The plan limit that stopped your last turn has reset. Continue the work from where you left off.";

impl Writer {
    pub fn is_limit_continuation(&self) -> bool {
        self.limit_turn.is_some()
    }

    pub fn continuation_due_at(&self) -> Option<i64> {
        self.limit_turn.as_ref()?["continuesAt"]
            .as_i64()?
            .checked_add(30_000)
    }

    pub fn open_after_limit(
        profile: &Path,
        session: &str,
        now: u64,
    ) -> ResultOf<(Self, queue::Prepared, Option<Value>)> {
        let mut index = SessionIndex::open(profile, session)?;
        if index.workspace.is_none() {
            return Err("project_unavailable");
        }
        let row = index.row();
        let last = &row["lastTurn"];
        if !(last["reason"] == "limit"
            || (last["reason"] == "failed" && last["failureReason"] == "usage_limit"))
            || last["continuesAt"]
                .as_u64()
                .is_none_or(|at| at == 0 || at.saturating_add(30_000) > now)
            || (!last["continuePaused"].is_null() && last["continuePaused"] != false)
            || !row["cancelledLimit"].is_null()
            || !row["parentId"].is_null()
            || !row["interrupted"].is_null()
            || !row["rewound"].is_null()
            || !row["pendingProvider"].is_null()
            || row["folderMoved"] == true
            || row["queuePaused"] == true
            || now > MAX_SAFE_INT
        {
            return Err("retry_failed");
        }
        if !last["continuesBy"].is_null() && last["continuesBy"] != row["agentId"] {
            return Err("handoff_required");
        }
        // A waiting user message takes precedence over the automatic prompt.
        let next = row["queue"].as_array().and_then(|q| q.first()).cloned();
        let (mut writer, prepared) = if let Some(item) = &next {
            let id = item["id"]
                .as_str()
                .and_then(parse_entry_id)
                .ok_or("invalid_entry")?;
            let writer = Writer::open_queued(profile, session, id)?;
            let prepared = queue::prepare(profile, &writer.cwd, item, now)?;
            (writer, prepared)
        } else {
            let writer = Writer::open(profile, session)?;
            if writer.resume.is_none() {
                return Err("retry_failed");
            }
            let prepared = queue::Prepared {
                text: AFTER_LIMIT.to_owned(),
                images: Vec::new(),
                files: Vec::new(),
                content: user_content(&json!({"text":AFTER_LIMIT}))?,
            };
            (writer, prepared)
        };
        if !writer.stale_open_entries.is_empty()
            || writer.stored_session["background"]
                .as_array()
                .is_some_and(|tasks| tasks.iter().any(|task| task["status"] == "running"))
        {
            return Err("session_busy");
        }
        // A reset must not revive an old quota wait after a later turn was
        // already appended but its session index update failed.
        let conn = db::open_threads_read(profile)?.ok_or("retry_failed")?;
        let thread = db::read_stored_thread(&conn, session)?.ok_or("retry_failed")?;
        if thread.updated_at != writer.thread_updated_at || thread.next_pos != writer.next_pos {
            return Err("conflict");
        }
        let tail = thread
            .entries
            .iter()
            .rev()
            .find(|e| e.kind != "git" && !(e.kind == "notice" && e.value["dismissed"] == true))
            .ok_or("retry_failed")?;
        if tail.kind == "notice" && tail.value["cause"] == "turn_failed" {
            let mut dismissed = tail.value.clone();
            dismissed["dismissed"] = json!(true);
            writer.stage_entry(tail.pos, dismissed);
        } else if tail.kind != "notice" || tail.value["cause"] != "out_of_credit" {
            return Err("retry_failed");
        }
        writer.limit_turn = Some(last.clone());
        Ok((writer, prepared, next))
    }

    pub fn open_retry(profile: &Path, session: &str) -> ResultOf<(Self, queue::Prepared)> {
        let mut index = SessionIndex::open(profile, session)?;
        if index.workspace.is_none() {
            return Err("project_unavailable");
        }
        let row = index.row();
        if !row["parentId"].is_null()
            || !row["interrupted"].is_null()
            || !row["pendingProvider"].is_null()
            || row["folderMoved"] == true
            || row["lastTurn"]["reason"] != "failed"
        {
            return Err("retry_failed");
        }
        let mut writer = Self::open_scoped(profile, session, None, None, Start::Retry)?;
        if !writer.stale_open_entries.is_empty() {
            return Err("session_busy");
        }
        let conn = db::open_threads_read(profile)?.ok_or("retry_failed")?;
        let thread = db::read_stored_thread(&conn, session)?.ok_or("retry_failed")?;
        if thread.updated_at != writer.thread_updated_at
            || thread.next_pos != writer.next_pos
            || thread.agent_id != writer.agent
            || thread.acp_session_id != writer.acp_session_id
        {
            return Err("conflict");
        }
        let entries = &thread.entries;
        let failed = db::trailing_turn_failed_notice_id(entries).ok_or("retry_failed")?;
        let notice = entries
            .iter()
            .rev()
            .find(|e| e.entry_id == failed)
            .ok_or("retry_failed")?;
        let at = entries
            .iter()
            .rposition(|e| e.kind == "user" && e.value["steered"] != true)
            .ok_or("retry_failed")?;
        let user = &entries[at];
        if user.pos >= notice.pos
            || entries[at..].iter().any(|e| e.kind == "takeover")
            || ["device", "channel", "approval", "kettu", "shown"]
                .iter()
                .any(|k| !user.value[*k].is_null())
            || (!user.value["from"].is_null() && user.value["from"]["event"]["kind"] != "retried")
        {
            return Err(RESTRICTED);
        }
        let partial = entries[at + 1..].iter().any(|e| {
            matches!(
                e.kind.as_str(),
                "agent" | "tool" | "plan" | "thought" | "turn_end" | "user"
            )
        });
        let prepared = if partial {
            if writer.resume.is_none() || writer.rewinding {
                return Err("retry_failed");
            }
            queue::Prepared {
                text: CONTINUE.to_owned(),
                images: Vec::new(),
                files: Vec::new(),
                content: user_content(&json!({"text":CONTINUE}))?,
            }
        } else {
            let prepared = retry_input(&writer, &user.entry_id, &user.value["content"])?;
            let mut original = user.value.clone();
            forget(&mut original, "agentRef");
            writer.user_entry = Some(TrackedEntry {
                pos: user.pos,
                entry: original.clone(),
            });
            writer.stage_entry(user.pos, original);
            prepared
        };
        // The dismissal and the retry start share the same SQLite write.
        let mut dismissed = notice.value.clone();
        dismissed["dismissed"] = json!(true);
        writer.stage_entry(notice.pos, dismissed);
        Ok((writer, prepared))
    }
}

fn retry_input(writer: &Writer, entry: &str, parts: &Value) -> ResultOf<queue::Prepared> {
    let parts = parts
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 21)
        .ok_or("retry_failed")?;
    let mut text = "";
    let mut images = Vec::new();
    let mut budget = IMAGE_BYTES;
    for (index, part) in parts.iter().enumerate() {
        if index == 0 && part["type"] == "text" && part.get("command").is_none() {
            text = part["text"].as_str().ok_or("retry_failed")?;
            if text.contains('\0')
                || utf16_len(text) > MAX_PROMPT_UNITS
                || text.trim_start().starts_with('/')
                || history::strip_legacy_bot_context(text) != text
            {
                return Err(RESTRICTED);
            }
            continue;
        }
        // Only immutable, session-owned copies can be reused. Reopening a
        // disk link from a label or a thumbnail risks sending a different file.
        if part["type"] != "ref" || images.len() >= 20 {
            return Err("attachment_unavailable");
        }
        let att = &part["ref"]["attachment"];
        let source = match part["ref"]["kind"].as_str() {
            Some("attachment") if att["type"] == "image" => {
                let hash = att["blob"]
                    .as_str()
                    .filter(|h| db::is_valid_blob_hash(h))
                    .ok_or("attachment_unavailable")?;
                thread_media::Source::Blob(hash)
            }
            Some("image") => thread_media::Source::Entry(entry, index),
            _ => return Err("attachment_unavailable"),
        };
        let bytes = thread_media::original(&writer.profile, &writer.session_id, source)?.bytes;
        let fallback_name = match img_magic(&bytes) {
            Some("image/png") => "image.png",
            Some("image/jpeg") => "image.jpeg",
            Some("image/gif") => "image.gif",
            Some("image/webp") => "image.webp",
            _ => return Err("invalid_blob"),
        };
        if part["ref"]["kind"] == "attachment" && att["size"] != bytes.len() as u64 {
            return Err("conflict");
        }
        budget = budget
            .checked_sub(bytes.len() as u64)
            .ok_or("text_too_long")?;
        let name = att["name"].as_str().unwrap_or(fallback_name);
        images.push(json!({"kind":"picture","name":name,"data":BASE64.encode(bytes)}));
    }
    let mut input = json!({"text": text});
    if !images.is_empty() {
        input["attachments"] = Value::Array(images);
    }
    let mut media = attachments::prepare(&writer.profile, &writer.cwd, &input)?;
    Ok(queue::Prepared {
        text: text.to_owned(),
        images: std::mem::take(&mut media.images),
        files: std::mem::take(&mut media.files),
        content: TurnContent {
            text: text.to_owned(),
            items: parts.clone(),
            blobs: Vec::new(),
            queued_media: vec![media],
        },
    })
}
