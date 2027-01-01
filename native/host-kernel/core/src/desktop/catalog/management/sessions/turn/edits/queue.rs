//! Queue items use the shared attachment store. Only attachment references reach sessions.json.
use super::*;
use crate::desktop::{attachments as store, runtime};
use base64::Engine as _;
use std::time::UNIX_EPOCH;

pub fn queued_text(item: &Value) -> Option<&str> {
    if [
        "approval",
        "from",
        "channel",
        "device",
        "kettu",
        "comments",
        "commentBatch",
        "steeredEntry",
        "unsentEntry",
    ]
    .iter()
    .any(|key| !item[*key].is_null())
    {
        return None;
    }
    let mut parts = item["content"].as_array()?.as_slice();
    let mut text = "";
    if let Some(first) = parts.first()
        && first["type"] == "text"
    {
        if first.get("command").is_some() {
            return None;
        }
        text = first["text"].as_str()?;
        if text.contains('\0')
            || text.encode_utf16().count() > MAX_PROMPT_UNITS
            || text.trim_start().starts_with('/')
        {
            return None;
        }
        parts = &parts[1..];
    }
    if parts.len() > store::ATTACHMENT_LIMIT
        || (parts.is_empty() && text.trim().is_empty())
        || !parts.iter().all(|part| {
            part["type"] == "ref"
                && part["ref"]["kind"] == "attachment"
                && part["ref"]["attachment"]["id"]
                    .as_str()
                    .is_some_and(store::is_valid_attachment_id)
        })
    {
        return None;
    }
    Some(text)
}

pub fn release(profile: &Path, item: &Value, now: u64) -> ResultOf<()> {
    let ids: Vec<_> = item["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "ref" && part["ref"]["kind"] == "attachment")
        .filter_map(|part| {
            part["ref"]["attachment"]["id"]
                .as_str()
                .filter(|id| store::is_valid_attachment_id(id))
                .map(str::to_owned)
        })
        .collect();
    store::release_unreferenced_attachments(profile, &ids, now)
}

pub fn enqueue(
    profile: &Path,
    session: &str,
    key: &str,
    submission: &Value,
    now: u64,
) -> ResultOf<Vec<Value>> {
    let media = runtime::attachments::eligible(submission)?;
    let text = submission["text"].as_str().ok_or(INVALID)?;
    if text.trim_start().starts_with('/') {
        return Err(RESTRICTED);
    }
    let mut index = SessionIndex::open(profile, session)?;
    let row = index.row();
    let mut queue = if row["queue"].is_null() {
        Vec::new()
    } else {
        row["queue"].as_array().ok_or(FAILED)?.clone()
    };
    if queue.len() >= 100 {
        return Err("session_busy");
    }
    if queue.iter().any(|item| item["id"] == key) {
        return Err("conflict");
    }
    let mut content = Vec::new();
    if !text.is_empty() {
        content.push(json!({"type":"text","text":text}));
    }
    let mut snapshots = Map::new();
    if media {
        let selections = store::parse_attachments(&submission["attachments"])?;
        let records = store::stage_batch(
            profile,
            &selections,
            || {
                row["worktree"]["cwd"]
                    .as_str()
                    .or_else(|| row["worktree"]["path"].as_str())
                    .or_else(|| row["projectPath"].as_str())
                    .map(str::to_owned)
                    .ok_or("project_unavailable")
            },
            text.len() as u64,
            now,
        )?;
        for (i, record) in records.iter().enumerate() {
            if record.hash.is_none()
                && let Some(modified) = submission["attachments"][i]["modified"].as_u64()
            {
                snapshots.insert(record.id.clone(), json!(modified));
            }
            content.push(
                json!({"type":"ref","ref":{"kind":"attachment","attachment":record.wire_view()}}),
            );
        }
    }
    let mut item = json!({"id":key,"at":now,"content":content});
    if !snapshots.is_empty() {
        item["nativeModified"] = Value::Object(snapshots);
    }
    queue.push(item);
    let result = match serde_json::to_vec(&queue) {
        Ok(raw) if raw.len() <= 4 * 1024 * 1024 => {
            row["queue"] = json!(queue);
            index.save()
        }
        Ok(_) => Err("text_too_long"),
        Err(_) => Err(INVALID),
    };
    if let Err(reason) = result {
        release(profile, queue.last().ok_or(FAILED)?, now).map_err(|_| "cleanup_failed")?;
        return Err(reason);
    }
    Ok(queue)
}

pub struct Prepared {
    pub text: String,
    pub images: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    pub content: TurnContent,
}

fn selection(
    store: &store::Store,
    record: &store::AttachmentRecord,
    item: &Value,
) -> ResultOf<Value> {
    if let Some(hash) = &record.hash {
        let (_, bytes) = store.read_bytes(&record.id)?;
        let actual = crate::desktop::history::hex_lower(&Sha256::digest(&bytes));
        if &actual != hash || record.size != Some(bytes.len() as u64) {
            return Err("conflict");
        }
        let image = record.kind == store::AttachmentType::Image;
        let mut selection = json!({"kind":if image{"picture"}else{"copy"},"name":record.name,"data":BASE64.encode(bytes)});
        if image && let Some(thumb) = &record.thumb {
            selection["thumb"] = json!(thumb);
        }
        return Ok(selection);
    }
    let path = record.path.as_deref().ok_or("not_found")?;
    let modified = match item["nativeModified"]
        .get(record.id.as_str())
        .and_then(Value::as_u64)
    {
        Some(snapshot) => snapshot,
        None => fs::symlink_metadata(path)
            .and_then(|meta| meta.modified())
            .map_err(|_| "not_found")?
            .duration_since(UNIX_EPOCH)
            .map_err(|_| INVALID)?
            .as_millis() as u64,
    };
    Ok(json!({"kind":"local","localPath":path,"size":record.size,"modified":modified}))
}

pub fn prepare(profile: &Path, cwd: &Path, item: &Value, now: u64) -> ResultOf<Prepared> {
    let text = queued_text(item).ok_or(RESTRICTED)?;
    let mut content = TurnContent {
        text: text.into(),
        items: Vec::new(),
        blobs: Vec::new(),
        queued_media: Vec::new(),
    };
    let mut images = Vec::new();
    let mut files = Vec::new();
    let mut prompt = text.len() as u64;
    let mut total = 0u64;
    let mut store = None;
    for part in item["content"].as_array().ok_or(INVALID)? {
        if part["type"] == "text" {
            content.items.push(json!({"type":"text","text":text}));
            continue;
        }
        let attachment = &part["ref"]["attachment"];
        if store.is_none() {
            store = Some(store::Store::load(profile, now)?);
        }
        let db = store.as_ref().ok_or(FAILED)?;
        let record = db.get(attachment["id"].as_str().ok_or(INVALID)?)?;
        if record.wire_view() != *attachment {
            return Err("conflict");
        }
        prompt = prompt.saturating_add(store::prompt_share(
            record.kind.as_str(),
            record.mime_type.as_deref(),
            record.size,
            record.animated,
        ));
        if record.hash.is_some() {
            total = total.saturating_add(record.size.ok_or(INVALID)?)
        }
        if total > store::ATTACHMENT_BYTES || prompt > store::PROMPT_BYTES {
            return Err("text_too_long");
        }
        // Disk images have already been copied into the store. Rehydrate one at
        // a time so a group of images need not fit one clipboard transfer.
        let input = json!({"text":"","attachments":[selection(db,record,item)?]});
        let mut user = user_content(&input)?;
        let mut media = runtime::attachments::prepare(profile, cwd, &input)?;
        let mut reference = user.items.pop().ok_or(INVALID)?;
        reference["ref"]["attachment"]["id"] =
            json!(format!("att:{}", content.queued_media.len() + 1));
        content.items.push(reference);
        content.blobs.append(&mut user.blobs);
        images.append(&mut media.images);
        files.append(&mut media.files);
        content.queued_media.push(media);
    }
    Ok(Prepared {
        text: text.into(),
        images,
        files,
        content,
    })
}
