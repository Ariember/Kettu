//! Native desktop attachments service and persistent store.
//!
//! Ports `native/desktop/preview/live-attachments.ts` and the attachment store
//! semantics of `src/agent-host/attachments.ts` so the GPUI broker handles
//! `attachments` (`stage`, `read`, `update`, `held`, `remove`) directly in Rust
//! while keeping `<profile>/state/attachments.json` and `<profile>/attachments/`
//! wire- and disk-compatible with drafts, turns, files, and Node fallback.

mod selection;
mod store;

#[cfg(test)]
mod tests;

pub use selection::{
    ATTACHMENT_BYTES, ATTACHMENT_LIMIT, EMBED_BYTES, IMAGE_BYTES, MAX_HELD_IDS,
    MAX_READ_IMAGE_BYTES, MAX_SAFE_INTEGER, MAX_TERMINAL_REFS_PER_MESSAGE, MEDIA_EMBED_BYTES,
    MODEL_IMAGE_TYPES, PROMPT_BYTES, REDACTED, Selection, TERMINAL_ID_CHARS, TERMINAL_NAME_CHARS,
    THUMB_CHARS, TerminalMentionRef, binary_attachment_mime, decode_bounded_image_base64,
    decode_canonical_base64, is_animated_gif, is_text_type, is_valid_attachment_id,
    is_valid_thumb_data_url, line_count, model_image_type, parse_attachments, parse_selection,
    parse_terminal_refs, prompt_share, safe_name, safe_remote_project_path, sent_bytes, text_of,
    text_thumb,
};
pub use store::{
    ATTACHMENT_MAX_AGE_MS, AttachmentRecord, AttachmentType, Store, blob_file_name,
    extract_user_content_attachment_refs,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};
use selection::{
    check_disk_path, is_allowed_absolute_root, is_strictly_inside, is_symlink_or_reparse,
    lowercase_dot_extension, normalize_canonical_path, open_verified_file, other_mime_for_ext,
    read_exact_verified, same_path, split_local_path, text_mime_for_ext, verify_dir_readable,
};
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

/// Outcome of `service_with_workspace`, carrying any staged/held/removed IDs so
/// callers (such as the GPUI broker) can maintain per-row tracking tables.
#[derive(Debug)]
pub struct ServiceOutcome {
    pub reply: Value,
    pub staged_id: Option<String>,
    pub untracked_ids: Vec<String>,
}

/// Resolved disk or stored-blob location for a host-held attachment record,
/// supporting draft inspection and turn materialization compatibility.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedStoredAttachment {
    pub record: AttachmentRecord,
    pub file_path: PathBuf,
    pub is_saved_blob: bool,
}

enum PreparedStage {
    DiskFolder {
        name: String,
        disk_path: String,
    },
    DiskFile {
        name: String,
        disk_path: String,
        mime_type: Option<String>,
        size: u64,
    },
    DiskImage {
        name: String,
        disk_path: String,
        mime: &'static str,
        bytes: Vec<u8>,
        thumb: Option<String>,
        animated: bool,
    },
    SavedBytes {
        name: String,
        mime: &'static str,
        bytes: Vec<u8>,
        thumb: Option<String>,
    },
}

/// Dispatches a GPUI `attachments` service request (`stage`, `read`, `update`,
/// `held`, `remove`) against `<profile>/state/attachments.json` and
/// `<profile>/attachments/`.
pub fn service_with_workspace<F>(
    profile: &Path,
    data: &Value,
    resolve_project: F,
    now_ms: u64,
) -> Result<ServiceOutcome, &'static str>
where
    F: FnOnce(Option<&str>) -> Result<String, &'static str>,
{
    let body = data.as_object().ok_or("invalid_request")?;
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "stage" => {
            if !body.contains_key("selection") {
                return Err("invalid_request");
            }
            for key in body.keys() {
                if !matches!(key.as_str(), "action" | "selection" | "project") {
                    return Err("invalid_request");
                }
            }
            let raw_selection = body.get("selection").ok_or("invalid_request")?;
            let requested_project = body.get("project").and_then(Value::as_str);
            let record = handle_stage_record(
                profile,
                raw_selection,
                || resolve_project(requested_project),
                now_ms,
            )?;
            let staged_id = record.id.clone();
            Ok(ServiceOutcome {
                reply: wire_host_attachment_view(&record),
                staged_id: Some(staged_id),
                untracked_ids: Vec::new(),
            })
        }
        "read" => {
            check_exact_keys(body, &["action", "id"])?;
            let reply = handle_read(profile, body.get("id").unwrap_or(&Value::Null), now_ms)?;
            Ok(ServiceOutcome {
                reply,
                staged_id: None,
                untracked_ids: Vec::new(),
            })
        }
        "update" => {
            if !body.contains_key("id") || !body.contains_key("thumb") {
                return Err("invalid_request");
            }
            for key in body.keys() {
                if !matches!(key.as_str(), "action" | "id" | "thumb" | "scaled") {
                    return Err("invalid_request");
                }
            }
            let reply = handle_update(
                profile,
                body.get("id").unwrap_or(&Value::Null),
                body.get("thumb").unwrap_or(&Value::Null),
                body.get("scaled"),
                now_ms,
            )?;
            Ok(ServiceOutcome {
                reply,
                staged_id: None,
                untracked_ids: Vec::new(),
            })
        }
        "held" => {
            check_exact_keys(body, &["action", "ids"])?;
            let (queried, reply) =
                handle_held_with_queried(profile, body.get("ids").unwrap_or(&Value::Null), now_ms)?;
            let held_set: HashSet<&str> = reply["ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let untracked_ids = queried
                .into_iter()
                .filter(|id| !held_set.contains(id.as_str()))
                .collect();
            Ok(ServiceOutcome {
                reply,
                staged_id: None,
                untracked_ids,
            })
        }
        "remove" => {
            check_exact_keys(body, &["action", "id"])?;
            let reply = handle_remove(profile, body.get("id").unwrap_or(&Value::Null), now_ms)?;
            let removed_id = reply["id"].as_str().unwrap_or_default().to_owned();
            Ok(ServiceOutcome {
                reply,
                staged_id: None,
                untracked_ids: if removed_id.is_empty() {
                    Vec::new()
                } else {
                    vec![removed_id]
                },
            })
        }
        _ => Err("invalid_request"),
    }
}

/// Projects a stored record into the wire shape returned by `attachments.stage`
/// and `attachments.update` (and persisted in drafts as `WireHostAttachment`).
pub fn wire_host_attachment_view(record: &AttachmentRecord) -> Value {
    record.wire_view()
}

/// Stages a single wire selection into the profile attachment store.
pub fn handle_stage<F>(
    profile: &Path,
    raw_selection: &Value,
    resolve_project: F,
    now_ms: u64,
) -> Result<Value, &'static str>
where
    F: FnOnce() -> Result<String, &'static str>,
{
    let record = handle_stage_record(profile, raw_selection, resolve_project, now_ms)?;
    Ok(wire_host_attachment_view(&record))
}

fn handle_stage_record<F>(
    profile: &Path,
    raw_selection: &Value,
    resolve_project: F,
    now_ms: u64,
) -> Result<AttachmentRecord, &'static str>
where
    F: FnOnce() -> Result<String, &'static str>,
{
    let parsed = parse_selection(raw_selection)?;
    let mut staged = stage_batch(profile, &[parsed], resolve_project, 0, now_ms)?;
    staged.pop().ok_or("request_failed")
}

/// Stages a validated batch of selections atomically. If any selection fails
/// preflight or persistence, zero records or blobs are left behind.
pub fn stage_batch<F>(
    profile: &Path,
    selections: &[Selection],
    resolve_project: F,
    initial_prompt_bytes: u64,
    now_ms: u64,
) -> Result<Vec<AttachmentRecord>, &'static str>
where
    F: FnOnce() -> Result<String, &'static str>,
{
    if selections.is_empty() || selections.len() > ATTACHMENT_LIMIT {
        return Err("invalid_request");
    }

    let project_root = if selections.iter().any(Selection::needs_project) {
        let raw_root = resolve_project()?;
        Some(verified_project_root(profile, Path::new(&raw_root))?)
    } else {
        None
    };

    let mut copies_bytes = 0_u64;
    let mut total_bytes = 0_u64;
    let mut prompt_bytes = initial_prompt_bytes;
    let mut prepared = Vec::with_capacity(selections.len());

    // Phase 1: complete all validation, disk inspection, secret checks, and budget
    // checks before writing any blob or mutating `state/attachments.json`.
    for item in selections {
        let stage = match item {
            Selection::Local {
                local_path,
                size,
                modified,
            } => {
                let (root, relative) = split_local_path(local_path)?;
                safe_name(&relative)?;
                let checked = check_disk_path(&root, &relative, *size, Some(*modified), false)?;
                let name = path_basename(&checked.canonical)?;
                let disk_path = path_to_string(&checked.canonical)?;
                match *size {
                    None => {
                        verify_dir_readable(&checked)?;
                        PreparedStage::DiskFolder { name, disk_path }
                    }
                    Some(file_size) => {
                        let file = open_verified_file(&checked, file_size, *modified)?;
                        prepare_disk_file(
                            file,
                            name,
                            disk_path,
                            file_size,
                            checked.modified_time,
                            true,
                            &mut prompt_bytes,
                        )?
                    }
                }
            }
            Selection::LocalImage {
                local_path,
                size,
                modified,
                thumb,
            } => {
                let (root, relative) = split_local_path(local_path)?;
                safe_name(&relative)?;
                let checked =
                    check_disk_path(&root, &relative, Some(*size), Some(*modified), false)?;
                total_bytes = total_bytes.saturating_add(*size);
                if *size > IMAGE_BYTES || total_bytes > ATTACHMENT_BYTES {
                    return Err("text_too_long");
                }
                let file = open_verified_file(&checked, *size, *modified)?;
                let name = path_basename(&checked.canonical)?;
                let disk_path = path_to_string(&checked.canonical)?;
                prepare_disk_image(
                    file,
                    name,
                    disk_path,
                    *size,
                    checked.modified_time,
                    thumb.clone(),
                    &mut prompt_bytes,
                )?
            }
            Selection::Folder { path } => {
                safe_name(path)?;
                let root = project_root.as_deref().ok_or("operation_restricted")?;
                let checked = check_disk_path(root, path, None, None, true)?;
                verify_dir_readable(&checked)?;
                let name = posix_basename(path)?;
                let disk_path = path_to_string(&checked.canonical)?;
                PreparedStage::DiskFolder { name, disk_path }
            }
            Selection::File {
                path,
                size,
                modified,
            } => {
                safe_name(path)?;
                let (Some(file_size), Some(file_modified)) = (*size, *modified) else {
                    return Err("invalid_request");
                };
                let root = project_root.as_deref().ok_or("operation_restricted")?;
                let checked =
                    check_disk_path(root, path, Some(file_size), Some(file_modified), true)?;
                let file = open_verified_file(&checked, file_size, file_modified)?;
                let name = posix_basename(path)?;
                let disk_path = path_to_string(&checked.canonical)?;
                prepare_disk_file(
                    file,
                    name,
                    disk_path,
                    file_size,
                    checked.modified_time,
                    false,
                    &mut prompt_bytes,
                )?
            }
            Selection::Image {
                path,
                size,
                modified,
                thumb,
            } => {
                safe_name(path)?;
                let (Some(file_size), Some(file_modified)) = (*size, *modified) else {
                    return Err("invalid_request");
                };
                let root = project_root.as_deref().ok_or("operation_restricted")?;
                let checked =
                    check_disk_path(root, path, Some(file_size), Some(file_modified), true)?;
                total_bytes = total_bytes.saturating_add(file_size);
                if file_size > IMAGE_BYTES || total_bytes > ATTACHMENT_BYTES {
                    return Err("text_too_long");
                }
                let file = open_verified_file(&checked, file_size, file_modified)?;
                let name = posix_basename(path)?;
                let disk_path = path_to_string(&checked.canonical)?;
                prepare_disk_image(
                    file,
                    name,
                    disk_path,
                    file_size,
                    checked.modified_time,
                    thumb.clone(),
                    &mut prompt_bytes,
                )?
            }
            Selection::Copy { name, data } => prepare_copied_bytes(
                name,
                data,
                false,
                None,
                &mut copies_bytes,
                &mut total_bytes,
                &mut prompt_bytes,
            )?,
            Selection::Picture { name, data, thumb } => prepare_copied_bytes(
                name,
                data,
                true,
                thumb.clone(),
                &mut copies_bytes,
                &mut total_bytes,
                &mut prompt_bytes,
            )?,
        };
        prepared.push(stage);
    }

    // Phase 2: persist all records into the attachment store, rolling back on error.
    let mut store = Store::load(profile, now_ms)?;
    let mut committed = Vec::with_capacity(prepared.len());
    for stage in prepared {
        let added = match stage {
            PreparedStage::DiskFolder { name, disk_path } => {
                store.add_disk_folder(name, disk_path, now_ms)
            }
            PreparedStage::DiskFile {
                name,
                disk_path,
                mime_type,
                size,
            } => store.add_disk_file(name, disk_path, mime_type, size, now_ms),
            PreparedStage::DiskImage {
                name,
                disk_path,
                mime,
                bytes,
                thumb,
                animated,
            } => store.add_disk_image(name, disk_path, mime, &bytes, thumb, animated, now_ms),
            PreparedStage::SavedBytes {
                name,
                mime,
                bytes,
                thumb,
            } => store.add_saved_bytes(name, mime, &bytes, thumb, now_ms),
        };
        match added {
            Ok(record) => committed.push(record),
            Err(err) => {
                let ids: Vec<String> = committed.into_iter().map(|r| r.id).collect();
                if store.release_staged_rollback(&ids).is_err() {
                    return Err("cleanup_failed");
                }
                return Err(err);
            }
        }
    }

    Ok(committed)
}

/// Reads a host-held attachment's saved bytes, classifying it as `image`, `text`
/// (with secret redaction), or `binary`. Matches `handleAttachmentRead`.
pub fn handle_read(profile: &Path, raw_id: &Value, now_ms: u64) -> Result<Value, &'static str> {
    let id = raw_id.as_str().ok_or("invalid_request")?;
    if !is_valid_attachment_id(id) {
        return Err("invalid_request");
    }
    let store = Store::load(profile, now_ms)?;
    let (record, bytes) = store.read_bytes(id)?;
    let size = bytes.len() as u64;
    if size > ATTACHMENT_BYTES {
        return Err("text_too_long");
    }

    if let Some(detected) = model_image_type(&bytes)
        && size <= MAX_READ_IMAGE_BYTES
    {
        let animated = detected == "image/gif" && is_animated_gif(&bytes);
        let mut out = json!({
            "id": id,
            "kind": "image",
            "mimeType": detected,
            "size": size,
            "data": BASE64_STANDARD.encode(&bytes),
        });
        if animated {
            out["animated"] = json!(true);
        }
        return Ok(out);
    }

    if size <= EMBED_BYTES
        && let Some(decoded_text) = text_of(&bytes)
    {
        let text = crate::desktop::files::redact_log_text(decoded_text);
        let redacted = text != decoded_text || text.contains(REDACTED);
        let mime_type = record
            .mime_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("text/plain");
        return Ok(json!({
            "id": id,
            "kind": "text",
            "mimeType": mime_type,
            "size": size,
            "text": text,
            "redacted": redacted,
        }));
    }

    let mime_type = record
        .mime_type
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("application/octet-stream");
    Ok(json!({
        "id": id,
        "kind": "binary",
        "mimeType": mime_type,
        "size": size,
    }))
}

/// Updates a host-held image attachment's thumbnail and optional scaled bytes.
/// Matches `handleAttachmentUpdate` and preserves animated GIF bytes.
pub fn handle_update(
    profile: &Path,
    raw_id: &Value,
    raw_thumb: &Value,
    raw_scaled: Option<&Value>,
    now_ms: u64,
) -> Result<Value, &'static str> {
    let id = raw_id.as_str().ok_or("invalid_request")?;
    if !is_valid_attachment_id(id) {
        return Err("invalid_request");
    }

    let thumb = match raw_thumb {
        Value::Null => None,
        Value::String(url) => {
            if !is_valid_thumb_data_url(url) {
                return Err("invalid_request");
            }
            Some(url.clone())
        }
        _ => return Err("invalid_request"),
    };

    let scaled: Option<(&'static str, Vec<u8>)> = match raw_scaled {
        None | Some(Value::Null) => None,
        Some(Value::Object(rec)) => {
            check_exact_keys(rec, &["mimeType", "dataBase64"])?;
            let raw_mime = rec
                .get("mimeType")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let &mime = MODEL_IMAGE_TYPES
                .iter()
                .find(|&&m| m == raw_mime)
                .ok_or("invalid_request")?;
            let raw_b64 = rec
                .get("dataBase64")
                .and_then(Value::as_str)
                .ok_or("invalid_request")?;
            let bytes = decode_bounded_image_base64(raw_b64, IMAGE_BYTES as usize)?;
            if model_image_type(&bytes) != Some(mime) {
                return Err("invalid_request");
            }
            Some((mime, bytes))
        }
        Some(_) => return Err("invalid_request"),
    };

    let mut store = Store::load(profile, now_ms)?;
    let scaled_ref = scaled.as_ref().map(|(m, b)| (*m, b.as_slice()));
    let updated = store.update(id, thumb, scaled_ref)?;
    Ok(wire_host_attachment_view(&updated))
}

/// Checks which draft attachment IDs are still held and renews their TTL.
/// Matches `handleAttachmentHeld`.
pub fn handle_held(profile: &Path, raw_ids: &Value, now_ms: u64) -> Result<Value, &'static str> {
    let (_, reply) = handle_held_with_queried(profile, raw_ids, now_ms)?;
    Ok(reply)
}

fn handle_held_with_queried(
    profile: &Path,
    raw_ids: &Value,
    now_ms: u64,
) -> Result<(Vec<String>, Value), &'static str> {
    let arr = raw_ids.as_array().ok_or("invalid_request")?;
    if arr.len() > MAX_HELD_IDS {
        return Err("invalid_request");
    }
    let mut unique = Vec::with_capacity(arr.len());
    let mut seen = HashSet::with_capacity(arr.len());
    for item in arr {
        let id = item.as_str().ok_or("invalid_request")?;
        if !is_valid_attachment_id(id) {
            return Err("invalid_request");
        }
        if seen.insert(id) {
            unique.push(id.to_owned());
        }
    }
    if unique.is_empty() {
        return Ok((unique, json!({ "ids": [] })));
    }
    let mut store = Store::load(profile, now_ms)?;
    let held = store.held(&unique, now_ms)?;
    Ok((unique, json!({ "ids": held })))
}

/// Removes a host-held attachment record and cleans up unreferenced saved bytes.
/// Matches `handleAttachmentRemove`.
pub fn handle_remove(profile: &Path, raw_id: &Value, now_ms: u64) -> Result<Value, &'static str> {
    let id = raw_id.as_str().ok_or("invalid_request")?;
    if !is_valid_attachment_id(id) {
        return Err("invalid_request");
    }
    let mut store = Store::load(profile, now_ms)?;
    store.remove(id)?;
    Ok(json!({ "id": id, "removed": true }))
}

/// Releases one or more attachment records without failing on already-removed IDs.
/// Matches `Attachments::release` for turn/queue/draft cleanup while protecting
/// attachments owned by recovery drafts, queued/rewound sessions, or shared drafts.
pub fn release_attachments(
    profile: &Path,
    ids: &[String],
    now_ms: u64,
) -> Result<(), &'static str> {
    if ids.is_empty() {
        return Ok(());
    }
    for id in ids {
        if !is_valid_attachment_id(id) {
            return Err("invalid_request");
        }
    }
    let mut store = Store::load(profile, now_ms)?;
    store.release(ids)
}

/// Renews `heldAt` for any `ids` currently held in `<profile>/state/attachments.json`
/// without creating the store when it does not exist yet. Used by persistent drafts
/// on save so host-held draft attachments do not expire while referenced.
pub fn renew_held_if_present(
    profile: &Path,
    ids: &[String],
    now_ms: u64,
) -> Result<(), &'static str> {
    if ids.is_empty() {
        return Ok(());
    }
    let state_file = profile.join("state").join("attachments.json");
    match fs::symlink_metadata(&state_file) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("request_failed"),
    }
    let mut unique = Vec::with_capacity(ids.len());
    let mut seen = HashSet::with_capacity(ids.len());
    for id in ids {
        if !is_valid_attachment_id(id) {
            return Err("invalid_request");
        }
        if seen.insert(id.as_str()) {
            unique.push(id.clone());
        }
    }
    let mut store = Store::load(profile, now_ms)?;
    let _ = store.held(&unique, now_ms)?;
    Ok(())
}

/// Releases attachment records from a deleted/purged draft only when verified
/// unreferenced by remaining persisted drafts, recovery drafts, and session state.
/// Never touches `<profile>/attachments/sent/` or creates missing store files.
pub fn release_unreferenced_attachments(
    profile: &Path,
    ids: &[String],
    now_ms: u64,
) -> Result<(), &'static str> {
    if ids.is_empty() {
        return Ok(());
    }
    let state_file = profile.join("state").join("attachments.json");
    match fs::symlink_metadata(&state_file) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err("request_failed"),
    }
    for id in ids {
        if !is_valid_attachment_id(id) {
            return Err("invalid_request");
        }
    }
    let mut store = Store::load(profile, now_ms)?;
    store.release_unreferenced(ids)
}

/// Resolves a stored host-held attachment record to its readable file path
/// (either its saved content-addressed blob or its granted disk path) for turn
/// delivery and draft verification.
pub fn resolve_stored_attachment(
    profile: &Path,
    id: &str,
    now_ms: u64,
) -> Result<ResolvedStoredAttachment, &'static str> {
    if !is_valid_attachment_id(id) {
        return Err("invalid_request");
    }
    let store = Store::load(profile, now_ms)?;
    let record = store.get(id)?.clone();
    if record.hash.is_some() {
        let blob_path = store.blob_path(&record)?;
        let meta = fs::symlink_metadata(&blob_path).map_err(|_| "not_found")?;
        if is_symlink_or_reparse(&meta) {
            return Err("operation_restricted");
        }
        if !meta.is_file() {
            return Err("not_found");
        }
        return Ok(ResolvedStoredAttachment {
            record,
            file_path: blob_path,
            is_saved_blob: true,
        });
    }
    let disk_path = record.path.as_deref().ok_or("not_found")?;
    let path = Path::new(disk_path);
    if !is_allowed_absolute_root(path) {
        return Err("operation_restricted");
    }
    let meta = fs::symlink_metadata(path).map_err(|_| "not_found")?;
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    let kind_ok = match record.kind {
        AttachmentType::Folder => meta.is_dir(),
        AttachmentType::File => meta.is_file(),
        AttachmentType::Image | AttachmentType::Text => false,
    };
    if !kind_ok {
        return Err("not_found");
    }
    let canonical = normalize_canonical_path(fs::canonicalize(path).map_err(|_| "not_found")?)?;
    Ok(ResolvedStoredAttachment {
        record,
        file_path: canonical,
        is_saved_blob: false,
    })
}

// ---------------------------------------------------------------------------
// Internal staging helpers
// ---------------------------------------------------------------------------

fn check_exact_keys(obj: &Map<String, Value>, expected: &[&str]) -> Result<(), &'static str> {
    if obj.len() != expected.len() || !expected.iter().all(|key| obj.contains_key(*key)) {
        return Err("invalid_request");
    }
    Ok(())
}

fn verified_project_root(profile: &Path, cwd: &Path) -> Result<PathBuf, &'static str> {
    if !is_allowed_absolute_root(cwd) {
        return Err("operation_restricted");
    }
    let meta = fs::symlink_metadata(cwd).map_err(|_| "invalid_path")?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err("operation_restricted");
    }
    let canonical = normalize_canonical_path(fs::canonicalize(cwd).map_err(|_| "invalid_path")?)?;
    let profile_canonical = fs::canonicalize(profile)
        .ok()
        .and_then(|p| normalize_canonical_path(p).ok());
    let in_profile = |p: &Path| same_path(&canonical, p) || is_strictly_inside(&canonical, p);
    if profile_canonical.as_deref().is_some_and(in_profile) || in_profile(profile) {
        return Err("operation_restricted");
    }
    Ok(canonical)
}

fn path_basename(path: &Path) -> Result<String, &'static str> {
    path.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or("invalid_path")
}

fn posix_basename(relative: &str) -> Result<String, &'static str> {
    relative
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or("invalid_path")
}

fn path_to_string(path: &Path) -> Result<String, &'static str> {
    path.to_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or("operation_restricted")
}

fn add_prompt_budget(prompt_bytes: &mut u64, delta: u64) -> Result<(), &'static str> {
    *prompt_bytes = prompt_bytes.saturating_add(delta);
    if *prompt_bytes > PROMPT_BYTES {
        return Err("text_too_long");
    }
    Ok(())
}

fn prepare_disk_file(
    file: fs::File,
    name: String,
    disk_path: String,
    file_size: u64,
    modified_time: std::time::SystemTime,
    reject_secret_text: bool,
    prompt_bytes: &mut u64,
) -> Result<PreparedStage, &'static str> {
    let ext = lowercase_dot_extension(&name);
    let named = other_mime_for_ext(&ext);
    let is_model_img_ext = named.is_some_and(|m| MODEL_IMAGE_TYPES.contains(&m));
    let read_limit = if is_model_img_ext {
        ATTACHMENT_BYTES
    } else {
        EMBED_BYTES
    };

    let mime_type = if file_size <= read_limit {
        let bytes = read_exact_verified(file, file_size, modified_time)?;
        if is_model_img_ext && model_image_type(&bytes).is_some() {
            // `addFileRecord` classifies valid model images as `type: "image"`, which
            // violates local `file` selection type parity.
            return Err("invalid_path");
        }
        if file_size <= EMBED_BYTES
            && let Some(text) = text_of(&bytes)
        {
            if reject_secret_text && crate::desktop::files::redact_log_text(text) != text {
                return Err("operation_restricted");
            }
            Some(text_mime_for_ext(&ext).unwrap_or("text/plain").to_owned())
        } else {
            Some(named.unwrap_or("application/octet-stream").to_owned())
        }
    } else {
        text_mime_for_ext(&ext).or(named).map(str::to_owned)
    };

    let share = prompt_share("file", mime_type.as_deref(), Some(file_size), false);
    add_prompt_budget(prompt_bytes, share)?;

    Ok(PreparedStage::DiskFile {
        name,
        disk_path,
        mime_type,
        size: file_size,
    })
}

fn prepare_disk_image(
    file: fs::File,
    name: String,
    disk_path: String,
    file_size: u64,
    modified_time: std::time::SystemTime,
    thumb: Option<String>,
    prompt_bytes: &mut u64,
) -> Result<PreparedStage, &'static str> {
    let ext = lowercase_dot_extension(&name);
    if !other_mime_for_ext(&ext).is_some_and(|m| MODEL_IMAGE_TYPES.contains(&m)) {
        return Err("invalid_path");
    }
    let bytes = read_exact_verified(file, file_size, modified_time)?;
    let mime = model_image_type(&bytes).ok_or("invalid_path")?;
    let animated = mime == "image/gif" && is_animated_gif(&bytes);
    let share = prompt_share("image", Some(mime), Some(file_size), animated);
    add_prompt_budget(prompt_bytes, share)?;
    Ok(PreparedStage::DiskImage {
        name,
        disk_path,
        mime,
        bytes,
        thumb,
        animated,
    })
}

fn prepare_copied_bytes(
    name: &str,
    encoded: &str,
    require_image: bool,
    thumb: Option<String>,
    copies_bytes: &mut u64,
    total_bytes: &mut u64,
    prompt_bytes: &mut u64,
) -> Result<PreparedStage, &'static str> {
    safe_name(name)?;
    let bytes = decode_canonical_base64(encoded)?;
    let size = bytes.len() as u64;
    *copies_bytes = copies_bytes.saturating_add(size);
    *total_bytes = total_bytes.saturating_add(size);
    if *copies_bytes > IMAGE_BYTES || *total_bytes > ATTACHMENT_BYTES {
        return Err("text_too_long");
    }

    if let Some(img_mime) = model_image_type(&bytes) {
        let animated = img_mime == "image/gif" && is_animated_gif(&bytes);
        let share = prompt_share("image", Some(img_mime), Some(size), animated);
        add_prompt_budget(prompt_bytes, share)?;
        return Ok(PreparedStage::SavedBytes {
            name: name.to_owned(),
            mime: img_mime,
            bytes,
            thumb,
        });
    }

    if require_image {
        return Err("invalid_request");
    }

    let mime = if size <= EMBED_BYTES
        && let Some(text) = text_of(&bytes)
    {
        if crate::desktop::files::redact_log_text(text) != text {
            return Err("operation_restricted");
        }
        binary_attachment_mime(name).unwrap_or("text/plain")
    } else {
        binary_attachment_mime(name).unwrap_or("application/octet-stream")
    };

    if is_text_type(Some(mime)) && size <= EMBED_BYTES && text_of(&bytes).is_some() {
        add_prompt_budget(prompt_bytes, size)?;
    }

    Ok(PreparedStage::SavedBytes {
        name: name.to_owned(),
        mime,
        bytes,
        thumb: None,
    })
}
