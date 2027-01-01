//! Local pure-Rust desktop artifacts service backed directly by `<profile>/state/threads.db`,
//! `<profile>/artifacts/content/`, `<profile>/state/artifact-positions.json`, and
//! `<profile>/state/artifact-project-files.json`.
//!
//! Covers local reads, listings, content projections (including diagram SVG layout), version
//! inspection/restore, comments (including node-anchored re-anchoring), positions, HTML
//! inspection/edits, canvas operations/conversion, document/typed writes with project sync,
//! Office import/export/save-back, offline frames/captures, runtime capabilities, and consent
//! management while preserving exact account ownership, project/session authorization, and payload
//! bounds.

mod canvas;
mod content;
mod db;
mod diagram;
mod export;
mod frame;
mod html;
mod image;
pub mod mcp;
mod office;
mod parse;
mod project_fs;
mod runtime;
mod sheet_csv;
mod state;
mod types;
mod validate;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::Connection;
use serde_json::{Map, Value, json};

use content::{
    check_document_for_write, compute_version_changes, extract_document_anchors,
    extract_document_images, extract_sheet_content, extract_slides_content, extract_web_overview,
    find_document_anchor, read_canvas_overview, reanchor_node_threads, sanitize_thread_wire,
};
use html::{
    HtmlPreviewMode, count_pages, edit_element, find_html_anchor, html_preview_mode,
    inspect_html_source, start_tag_at, with_param_values,
};
use image::build_image_response;
use parse::{ParsedCommentAnchorInput, ParsedRequest, parse_request};
use state::{
    ProfileContext, check_profile_ready_for_local, ensure_profile_root_for_create,
    keep_local_position, load_project_files, now_ms, read_content_bytes, read_local_position,
    stop_project_file_sync,
};
use types::*;

/// Handles one `"artifacts"` desktop service request synchronously on the host thread.
///
/// - `profile`: resolved Oinas profile root directory.
/// - `data`: raw request JSON payload (`{ "action": ... }`).
/// - `session`: real session id bound to the current UI row, if any.
/// - `projects`: authorized `(project_path, handle)` pairs for this desktop session.
/// - `sessions`: authorized `(real_session_id, handle)` pairs for this desktop session.
pub fn service(
    profile: &Path,
    data: &Value,
    session: Option<&str>,
    projects: &[(String, String)],
    sessions: &[(String, String)],
) -> Result<Value, &'static str> {
    service_with_events(profile, data, session, projects, sessions).map(|(value, _)| value)
}

/// Handles one `"artifacts"` desktop service request and returns `(response, events)` where
/// `events` are `token = 0` push payloads matching `live-artifacts.ts` (`changed`, `version`,
/// `seen`, `comments`, `consentsChanged`), emitted only after a mutation commits.
pub fn service_with_events(
    profile: &Path,
    data: &Value,
    _session: Option<&str>,
    projects: &[(String, String)],
    sessions: &[(String, String)],
) -> Result<(Value, Vec<Value>), &'static str> {
    dispatch(profile, data, projects, sessions, false)
}

// The admin permission list accepts an unknown sampling agent. The artifact
// editor still requires a resolved agent before displaying sampling consent.
pub(super) fn admin_consents(
    profile: &Path,
    id: Option<&str>,
) -> Result<(Value, Vec<Value>), &'static str> {
    let data = match id {
        Some(id) => json!({"action":"revokeConsent","id":id}),
        None => json!({"action":"consents"}),
    };
    dispatch(profile, &data, &[], &[], true)
}

fn dispatch(
    profile: &Path,
    data: &Value,
    projects: &[(String, String)],
    sessions: &[(String, String)],
    admin: bool,
) -> Result<(Value, Vec<Value>), &'static str> {
    let req = parse_request(data, projects)?;
    let profile_exists = check_profile_ready_for_local(profile)?;

    if !profile_exists {
        match &req {
            ParsedRequest::OpenOfficeFile { project_path, .. } => {
                if !is_authorized_project(project_path, projects) {
                    return Err("project_unavailable");
                }
                ensure_profile_root_for_create(profile)?;
            }
            ParsedRequest::Import { .. } => {
                ensure_profile_root_for_create(profile)?;
            }
            _ => return handle_without_profile(&req, projects).map(|v| (v, Vec::new())),
        }
    }

    let mut ctx = ProfileContext::load(profile, sessions)?;

    match req {
        ParsedRequest::List => {
            let conn = db::open_read(profile)?;
            let lists = fetch_lists_from_conn(conn.as_ref(), &ctx)?;
            let mut obj = lists;
            obj.insert("action".into(), json!("list"));
            Ok((Value::Object(obj), Vec::new()))
        }
        ParsedRequest::Hidden => {
            let conn = db::open_read(profile)?;
            let ids = match conn.as_ref() {
                Some(c) => db::hidden_ids(c, ctx.account_id.as_deref(), &ctx.legacy_owners)?,
                None => Vec::new(),
            };
            Ok((
                json!({
                    "action": "hidden",
                    "ids": ids,
                    "count": ids.len(),
                }),
                Vec::new(),
            ))
        }
        ParsedRequest::Read {
            id,
            version,
            mark_seen,
        } => handle_read(profile, &ctx, projects, &id, version, mark_seen),
        ParsedRequest::Rename { id, title } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let changed = db::rename_artifact(&mut conn, &id, &title, ctx.account_id.as_deref())?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("rename"));
            lists.insert("id".into(), json!(id));
            lists.insert("title".into(), json!(title));
            let events = if changed {
                vec![event_changed()]
            } else {
                Vec::new()
            };
            Ok((Value::Object(lists), events))
        }
        ParsedRequest::Trash { id } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            db::trash_artifact(&mut conn, &id, now_ms(), ctx.account_id.as_deref())?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("trash"));
            lists.insert("id".into(), json!(id));
            Ok((Value::Object(lists), vec![event_changed()]))
        }
        ParsedRequest::Restore { id } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            db::restore_artifact(&mut conn, &id, ctx.account_id.as_deref())?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("restore"));
            lists.insert("id".into(), json!(id));
            Ok((Value::Object(lists), vec![event_changed()]))
        }
        ParsedRequest::Erase { id } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            db::erase_artifact(&mut conn, profile, &id, ctx.account_id.as_deref())?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("erase"));
            lists.insert("id".into(), json!(id));
            Ok((Value::Object(lists), vec![event_changed()]))
        }
        ParsedRequest::RestoreVersion {
            id,
            version,
            base_version,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let artifact =
                db::get_artifact_record(&conn, &id, ctx.account_id.as_deref(), &ctx.legacy_owners)?;
            if artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            if artifact.head != base_version || version >= artifact.head {
                return Err("conflict");
            }
            let _target = db::get_found_version(
                &conn,
                &id,
                Some(version),
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            let next_ver = db::restore_version(
                &mut conn,
                &id,
                version,
                base_version,
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            let sync_event =
                project_fs::sync_after_write(profile, &conn, &mut ctx, projects, &id, next_ver);
            let (detail, _) = build_detail(
                profile,
                &conn,
                &ctx,
                projects,
                &id,
                Some(next_ver),
                false,
                false,
            )?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("restoreVersion"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(next_ver));
            lists.insert("detail".into(), detail);
            let mut events = vec![event_changed(), event_version(&id, next_ver)];
            if let Some(ev) = sync_event {
                events.push(ev);
            }
            Ok((Value::Object(lists), events))
        }
        ParsedRequest::Watch { id } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if let Some(ti) = &found.type_info
                && ti.format != 1
            {
                return Err("operation_restricted");
            }
            Ok((json!({ "action": "watch", "id": id }), Vec::new()))
        }
        ParsedRequest::Unwatch { id } => Ok((json!({ "action": "unwatch", "id": id }), Vec::new())),
        ParsedRequest::View { id, page } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let _ =
                db::get_artifact_record(&conn, &id, ctx.account_id.as_deref(), &ctx.legacy_owners)?;
            Ok((
                json!({ "action": "view", "id": id, "page": page }),
                Vec::new(),
            ))
        }
        ParsedRequest::Position { id } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let _ =
                db::get_artifact_record(&conn, &id, ctx.account_id.as_deref(), &ctx.legacy_owners)?;
            let pos = read_local_position(profile, &id)?;
            Ok((
                json!({ "action": "position", "id": id, "position": pos }),
                Vec::new(),
            ))
        }
        ParsedRequest::KeepPosition { id, position } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let artifact =
                db::get_artifact_record(&conn, &id, ctx.account_id.as_deref(), &ctx.legacy_owners)?;
            if artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            keep_local_position(profile, &id, &position, now_ms())?;
            Ok((json!({ "action": "keepPosition", "id": id }), Vec::new()))
        }
        ParsedRequest::Comments { id } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            let raw_threads = read_and_reanchor_threads(profile, &conn, &found, &ctx)?;
            let truncated = raw_threads.len() > MAX_THREADS;
            let threads: Vec<Value> = raw_threads
                .iter()
                .take(MAX_THREADS)
                .filter_map(sanitize_thread_wire)
                .collect();
            Ok((
                json!({
                    "action": "comments",
                    "id": id,
                    "threads": threads,
                    "truncated": truncated,
                }),
                Vec::new(),
            ))
        }
        ParsedRequest::Comment { id, body, anchor } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            let kind = classify_kind(
                found.type_info.as_ref().map(|t| t.name.as_str()),
                found.version.pages,
                found.files.iter().any(|f| f.path == CANVAS_FILE),
            );
            let built_anchor = build_comment_anchor(kind, found.artifact.head, anchor.as_ref());
            let at = now_ms();
            let thread_id = new_thread_id(at)?;
            let created = db::add_thread(
                &mut conn,
                &id,
                &thread_id,
                &built_anchor,
                &body,
                at,
                ctx.account_id.as_deref(),
            )?;
            let wire = sanitize_thread_wire(&created).ok_or("request_failed")?;
            Ok((
                json!({ "action": "comment", "id": id, "thread": wire }),
                vec![event_comments(&id)],
            ))
        }
        ParsedRequest::Reply {
            id,
            thread_id,
            body,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let updated = db::reply_thread(
                &mut conn,
                &id,
                &thread_id,
                &body,
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            let wire = sanitize_thread_wire(&updated).ok_or("request_failed")?;
            Ok((
                json!({ "action": "reply", "id": id, "thread": wire }),
                vec![event_comments(&id)],
            ))
        }
        ParsedRequest::Resolve {
            id,
            thread_id,
            resolved,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let updated = db::resolve_thread(
                &mut conn,
                &id,
                &thread_id,
                resolved,
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            let wire = sanitize_thread_wire(&updated).ok_or("request_failed")?;
            Ok((
                json!({ "action": "resolve", "id": id, "thread": wire }),
                vec![event_comments(&id)],
            ))
        }
        ParsedRequest::DeleteComment { id, thread_id } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            db::delete_thread(&mut conn, &id, &thread_id, ctx.account_id.as_deref())?;
            Ok((
                json!({ "action": "deleteComment", "id": id, "threadId": thread_id }),
                vec![event_comments(&id)],
            ))
        }
        ParsedRequest::DeleteCommentMessage {
            id,
            thread_id,
            comment_n,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let updated = db::delete_comment_message(
                &mut conn,
                &id,
                &thread_id,
                comment_n,
                ctx.account_id.as_deref(),
            )?;
            let wire = match updated {
                None => Value::Null,
                Some(t) => sanitize_thread_wire(&t).ok_or("request_failed")?,
            };
            Ok((
                json!({
                    "action": "deleteCommentMessage",
                    "id": id,
                    "threadId": thread_id,
                    "commentN": comment_n,
                    "thread": wire,
                }),
                vec![event_comments(&id)],
            ))
        }
        ParsedRequest::Repin {
            id,
            thread_id,
            anchor,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            let kind = classify_kind(
                found.type_info.as_ref().map(|t| t.name.as_str()),
                found.version.pages,
                found.files.iter().any(|f| f.path == CANVAS_FILE),
            );
            let built_anchor = build_comment_anchor(kind, found.artifact.head, Some(&anchor));
            let updated = db::repin_thread(
                &mut conn,
                &id,
                &thread_id,
                &built_anchor,
                ctx.account_id.as_deref(),
            )?;
            let wire = sanitize_thread_wire(&updated).ok_or("request_failed")?;
            Ok((
                json!({ "action": "repin", "id": id, "thread": wire }),
                vec![event_comments(&id)],
            ))
        }
        ParsedRequest::MarkSent {
            id,
            thread_ids,
            session_id,
            sent_comments,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            db::mark_threads_sent(
                &mut conn,
                &id,
                &thread_ids,
                &session_id,
                sent_comments.as_deref(),
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            Ok((
                json!({
                    "action": "markSent",
                    "id": id,
                    "threadIds": thread_ids,
                    "sessionId": session_id,
                }),
                vec![event_comments(&id)],
            ))
        }
        ParsedRequest::Image { id, version, path } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let found = db::get_found_version(
                &conn,
                &id,
                Some(version),
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.version.version != version {
                return Err("conflict");
            }
            let entry = found
                .files
                .iter()
                .find(|f| f.path == path)
                .ok_or("not_found")?;
            if entry.size.max(0) as usize > MAX_IMAGE_BYTES {
                return Ok((
                    json!({
                        "action": "image",
                        "status": "too_large",
                        "id": id,
                        "version": version,
                        "path": path,
                        "size": entry.size.max(0),
                        "maxBytes": MAX_IMAGE_BYTES,
                    }),
                    Vec::new(),
                ));
            }
            let bytes = match read_content_bytes(profile, &entry.hash, MAX_IMAGE_BYTES) {
                Ok(b) => b,
                Err("text_too_long") => {
                    return Ok((
                        json!({
                            "action": "image",
                            "status": "too_large",
                            "id": id,
                            "version": version,
                            "path": path,
                            "size": entry.size.max(0),
                            "maxBytes": MAX_IMAGE_BYTES,
                        }),
                        Vec::new(),
                    ));
                }
                Err(e) => return Err(e),
            };
            Ok((
                build_image_response(&id, version, &path, &bytes),
                Vec::new(),
            ))
        }
        ParsedRequest::ReadFile { id, version, path } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let found = db::get_found_version(
                &conn,
                &id,
                Some(version),
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            let entry = found
                .files
                .iter()
                .find(|f| f.path == path)
                .ok_or("not_found")?;
            if entry.size.max(0) as usize > MAX_READ_FILE_BYTES {
                return Err("text_too_long");
            }
            let bytes = read_content_bytes(profile, &entry.hash, MAX_READ_FILE_BYTES)?;
            Ok((
                json!({
                    "action": "readFile",
                    "id": id,
                    "version": version,
                    "path": path,
                    "type": artifact_file_type(&path),
                    "base64": STANDARD.encode(&bytes),
                }),
                Vec::new(),
            ))
        }
        ParsedRequest::InspectHtml { id, version, path } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let found = db::get_found_version(
                &conn,
                &id,
                Some(version),
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            let entry = found
                .files
                .iter()
                .find(|f| f.path == path)
                .ok_or("not_found")?;
            if entry.size.max(0) as usize > MAX_HTML_INSPECT_CHARS {
                return Err("text_too_long");
            }
            let bytes = read_content_bytes(profile, &entry.hash, MAX_HTML_INSPECT_CHARS)?;
            let html_text = decode_utf8_ignore_bom(&bytes);
            Ok((
                json!({
                    "action": "inspectHtml",
                    "id": id,
                    "inspection": inspect_html_source(&path, version, &html_text),
                }),
                Vec::new(),
            ))
        }
        ParsedRequest::SetParams {
            id,
            base_version,
            path,
            values,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            let kind = classify_kind(
                found.type_info.as_ref().map(|t| t.name.as_str()),
                found.version.pages,
                found.files.iter().any(|f| f.path == CANVAS_FILE),
            );
            if kind != "canvas" && kind != "web" {
                return Err("operation_restricted");
            }
            let file = found
                .files
                .iter()
                .find(|f| f.path == path)
                .ok_or("not_found")?;
            if !is_html_path(&file.path) {
                return Err("not_found");
            }
            db::check_from_base(&conn, &found.artifact, base_version, &[path.clone()], false)?;
            let raw_bytes = read_content_bytes(profile, &file.hash, MAX_DISK_FILE_BYTES)?;
            let current_html = String::from_utf8_lossy(&raw_bytes);
            let edited = with_param_values(&current_html, &values)?;
            let edited_bytes = edited.as_bytes();
            if edited_bytes.len() > MAX_DISK_FILE_BYTES {
                return Err("invalid_request");
            }
            let next_ver = db::write_single_file_version(
                &mut conn,
                profile,
                &id,
                base_version,
                &path,
                edited_bytes,
                None,
                None,
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            let (detail, _) = build_detail(
                profile,
                &conn,
                &ctx,
                projects,
                &id,
                Some(next_ver),
                false,
                false,
            )?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("setParams"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(next_ver));
            lists.insert("detail".into(), detail);
            Ok((
                Value::Object(lists),
                vec![event_changed(), event_version(&id, next_ver)],
            ))
        }
        ParsedRequest::EditElement {
            id,
            base_version,
            path,
            offset,
            style,
            text,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            let kind = classify_kind(
                found.type_info.as_ref().map(|t| t.name.as_str()),
                found.version.pages,
                found.files.iter().any(|f| f.path == CANVAS_FILE),
            );
            if kind != "canvas" && kind != "web" {
                return Err("operation_restricted");
            }
            let file = found
                .files
                .iter()
                .find(|f| f.path == path)
                .ok_or("not_found")?;
            if !is_html_path(&file.path) {
                return Err("not_found");
            }
            db::check_from_base(&conn, &found.artifact, base_version, &[path.clone()], false)?;
            let raw_bytes = read_content_bytes(profile, &file.hash, MAX_DISK_FILE_BYTES)?;
            let slice = raw_bytes
                .strip_prefix(&[0xef, 0xbb, 0xbf])
                .unwrap_or(&raw_bytes);
            let current_html = std::str::from_utf8(slice).map_err(|_| "invalid_request")?;
            let edited = edit_element(current_html, offset, style.as_ref(), text.as_deref())?;
            let edited_bytes = edited.as_bytes();
            if edited_bytes.len() > MAX_DISK_FILE_BYTES {
                return Err("invalid_request");
            }
            let pages_opt = if path == ARTIFACT_ENTRY {
                Some(count_pages(&edited))
            } else {
                None
            };
            let next_ver = db::write_single_file_version(
                &mut conn,
                profile,
                &id,
                base_version,
                &path,
                edited_bytes,
                pages_opt,
                None,
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            let (detail, _) = build_detail(
                profile,
                &conn,
                &ctx,
                projects,
                &id,
                Some(next_ver),
                false,
                false,
            )?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("editElement"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(next_ver));
            lists.insert("detail".into(), detail);
            Ok((
                Value::Object(lists),
                vec![event_changed(), event_version(&id, next_ver)],
            ))
        }
        ParsedRequest::WriteContent {
            id,
            base_version,
            text,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            let Some(type_info) = &found.type_info else {
                return Err("operation_restricted");
            };
            if type_info.format != 1 {
                return Err("operation_restricted");
            }
            let bytes = text.as_bytes();
            if bytes.len() > MAX_INLINE_FILE_BYTES {
                return Err("text_too_long");
            }
            let existing_paths: HashSet<String> =
                found.files.iter().map(|f| f.path.clone()).collect();
            let entry_path = match type_info.name.as_str() {
                "document" => {
                    check_document_for_write(&text, &existing_paths)?;
                    DOCUMENT_ENTRY
                }
                "slides" => {
                    let existing_images: HashSet<String> = existing_paths
                        .into_iter()
                        .filter(|p| is_image_path(p))
                        .collect();
                    validate::parse_deck_validate(&text, &existing_images)?;
                    SLIDES_ENTRY
                }
                "sheet" => {
                    validate::parse_workbook_validate(&text)?;
                    SHEET_ENTRY
                }
                "diagram" => {
                    validate::parse_diagram_validate(&text)?;
                    DIAGRAM_ENTRY
                }
                _ => return Err("operation_restricted"),
            };
            if found.artifact.head != base_version {
                return Err("conflict");
            }
            let next_ver = db::write_single_file_version(
                &mut conn,
                profile,
                &id,
                base_version,
                entry_path,
                bytes,
                Some(1),
                Some(type_info),
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            let sync_event =
                project_fs::sync_after_write(profile, &conn, &mut ctx, projects, &id, next_ver);
            let (detail, _) = build_detail(
                profile,
                &conn,
                &ctx,
                projects,
                &id,
                Some(next_ver),
                false,
                false,
            )?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("writeContent"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(next_ver));
            lists.insert("detail".into(), detail);
            let mut events = vec![event_changed(), event_version(&id, next_ver)];
            if let Some(ev) = sync_event {
                events.push(ev);
            }
            Ok((Value::Object(lists), events))
        }
        ParsedRequest::StopSync {
            id,
            version,
            project_file,
        } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            let scratch = ctx.is_scratch(&found.artifact.project);
            if scratch || found.artifact.project.is_empty() {
                return Err("operation_restricted");
            }
            let kind = classify_kind(
                found.type_info.as_ref().map(|t| t.name.as_str()),
                found.version.pages,
                found.files.iter().any(|f| f.path == CANVAS_FILE),
            );
            if !matches!(kind, "document" | "slides" | "sheet") {
                return Err("operation_restricted");
            }
            if project_file.is_some() && kind != "document" {
                return Err("operation_restricted");
            }
            if !is_authorized_project(&found.artifact.project, projects) {
                return Err("project_unavailable");
            }
            if let Some(expected_ver) = version
                && found.artifact.head != expected_ver
            {
                return Err("conflict");
            }
            let synced_doc = ctx.project_files.synced.get(&id).cloned();
            let synced_office = ctx
                .project_files
                .office
                .get(&id)
                .filter(|v| v.get("sync").and_then(Value::as_bool) == Some(true))
                .and_then(|v| v.get("path"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let is_doc_sync = kind == "document" && synced_doc.is_some();
            let is_office_sync = !is_doc_sync && synced_office.is_some();
            let stopped_path = if is_doc_sync {
                synced_doc.clone()
            } else {
                synced_office
            };
            let Some(stopped_path) = stopped_path else {
                return Err("conflict");
            };
            if let Some(ref expected_pf) = project_file
                && synced_doc.as_deref() != Some(expected_pf.as_str())
            {
                return Err("conflict");
            }
            if !stop_project_file_sync(profile, &id)? {
                return Err("conflict");
            }
            ctx.project_files = load_project_files(profile)?;
            if (is_doc_sync && ctx.project_files.synced.contains_key(&id))
                || (is_office_sync
                    && ctx
                        .project_files
                        .office
                        .get(&id)
                        .and_then(|v| v.get("sync"))
                        .and_then(Value::as_bool)
                        == Some(true))
            {
                return Err("request_failed");
            }
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("stopSync"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(found.artifact.head));
            lists.insert("stoppedPath".into(), json!(stopped_path));
            Ok((Value::Object(lists), vec![event_changed()]))
        }
        ParsedRequest::Consents => {
            let conn = db::open_read(profile)?;
            let rows = match conn.as_ref() {
                Some(c) => db::list_consents(c, ctx.account_id.as_deref(), &ctx.legacy_owners)?,
                None => Vec::new(),
            };
            let wire_rows: Vec<Value> = rows
                .iter()
                .map(|r| project_consent_row(r, &ctx, admin))
                .collect();
            Ok((
                json!({ "action": "consents", "rows": wire_rows }),
                Vec::new(),
            ))
        }
        ParsedRequest::RevokeConsent { id } => {
            if db::open_read(profile)?.is_none() {
                return Ok((
                    json!({ "action": "revokeConsent", "id": id, "rows": [] }),
                    Vec::new(),
                ));
            }
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let changed = db::revoke_consent(&mut conn, &id, ctx.account_id.as_deref())?;
            let after = db::list_consents(&conn, ctx.account_id.as_deref(), &ctx.legacy_owners)?;
            let wire_rows: Vec<Value> = after
                .iter()
                .map(|r| project_consent_row(r, &ctx, admin))
                .collect();
            let events = if changed {
                vec![event_consents_changed()]
            } else {
                Vec::new()
            };
            Ok((
                json!({ "action": "revokeConsent", "id": id, "rows": wire_rows }),
                events,
            ))
        }
        ParsedRequest::SaveToProject {
            id,
            version,
            path,
            sync,
            replace,
        } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let (saved_path, sync_changed) = project_fs::handle_save_to_project(
                profile, &conn, &mut ctx, projects, &id, version, &path, sync, replace,
            )?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("saveToProject"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(version));
            lists.insert("path".into(), json!(saved_path));
            lists.insert("sync".into(), json!(sync));
            let events = if sync_changed {
                vec![event_changed()]
            } else {
                Vec::new()
            };
            Ok((Value::Object(lists), events))
        }
        ParsedRequest::OfficeSummary { project_path, path } => {
            if !is_authorized_project(&project_path, projects) {
                return Err("project_unavailable");
            }
            let summary = project_fs::handle_office_summary(&project_path, &path)?;
            Ok((summary, Vec::new()))
        }
        ParsedRequest::OpenOfficeFile {
            project_path,
            path,
            sync,
        } => {
            if !is_authorized_project(&project_path, projects) {
                return Err("project_unavailable");
            }
            let mut conn = db::open_write_if_exists(profile)?;
            if let Some(ref mut c) = conn {
                db::claim_legacy_owners(c, &ctx.legacy_owners)?;
            }
            let id = project_fs::handle_open_office_file(
                profile,
                &mut conn,
                &mut ctx,
                &project_path,
                &path,
                sync,
            )?;
            let mut lists = fetch_lists_from_conn(conn.as_ref(), &ctx)?;
            lists.insert("action".into(), json!("openOfficeFile"));
            lists.insert("id".into(), json!(id));
            Ok((Value::Object(lists), vec![event_changed()]))
        }
        ParsedRequest::SaveBack {
            id,
            version,
            sync,
            ask,
            replace,
        } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let saved_path = project_fs::handle_save_back(
                profile, &conn, &mut ctx, projects, &id, version, sync, ask, replace,
            )?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("saveBack"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(version));
            lists.insert("path".into(), json!(saved_path));
            Ok((Value::Object(lists), vec![event_changed()]))
        }
        ParsedRequest::CanvasOps {
            id,
            ops,
            client: _,
            client_seq,
        } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            let Some(canvas_file) = found.files.iter().find(|f| f.path == CANVAS_FILE) else {
                return Err("operation_restricted");
            };
            let raw_bytes = read_content_bytes(profile, &canvas_file.hash, MAX_INLINE_FILE_BYTES)?;
            let current_json = decode_utf8_ignore_bom(&raw_bytes);
            let avail: HashSet<String> = found.files.iter().map(|f| f.path.clone()).collect();
            let (next_json, _next_doc, page_count) =
                canvas::apply_canvas_ops_to_doc(&current_json, &ops, &avail)?;
            let next_ver = db::write_single_file_version(
                &mut conn,
                profile,
                &id,
                found.artifact.head,
                CANVAS_FILE,
                next_json.as_bytes(),
                Some(page_count as i64),
                None,
                now_ms(),
                ctx.account_id.as_deref(),
            )?;
            let updated_found = db::get_found_version(
                &conn,
                &id,
                Some(next_ver),
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            let overview = read_canvas_overview(profile, &updated_found, true).ok();
            let seq = client_seq.saturating_add(1).max(1);
            Ok((
                json!({
                    "action": "canvasOps",
                    "id": id,
                    "seq": seq,
                    "overview": overview,
                }),
                vec![event_changed(), event_version(&id, next_ver)],
            ))
        }
        ParsedRequest::CanvasConvert { id } => {
            let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
            let found = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            if found.artifact.deleted_at.is_some() {
                return Err("conflict");
            }
            if found.type_info.is_some() {
                return Err("operation_restricted");
            }
            let prev_head = found.artifact.head;
            let (next_ver, from_ver) = if found.files.iter().any(|f| f.path == CANVAS_FILE) {
                (prev_head, Value::Null)
            } else {
                let entry = found
                    .files
                    .iter()
                    .find(|f| f.path == ARTIFACT_ENTRY)
                    .ok_or("operation_restricted")?;
                let bytes = read_content_bytes(profile, &entry.hash, MAX_DISK_FILE_BYTES)?;
                let html = decode_utf8_ignore_bom(&bytes);
                let (_doc, split_files, page_count) = canvas::split_legacy_canvas(&html)?;
                let mut file_map: HashMap<&str, Option<&[u8]>> = HashMap::new();
                file_map.insert(ARTIFACT_ENTRY, None);
                for (path, data) in &split_files {
                    file_map.insert(path.as_str(), Some(data.as_slice()));
                }
                let next = db::write_version(
                    &mut conn,
                    profile,
                    &id,
                    prev_head,
                    db::VersionEdit {
                        files: file_map,
                        pages: Some(page_count as i64),
                        expected_type: None,
                        agent: None,
                    },
                    now_ms(),
                    ctx.account_id.as_deref(),
                )?;
                (next, json!(prev_head))
            };
            let (detail, _) = build_detail(
                profile,
                &conn,
                &ctx,
                projects,
                &id,
                Some(next_ver),
                false,
                false,
            )?;
            let mut lists = fetch_lists_from_conn(Some(&conn), &ctx)?;
            lists.insert("action".into(), json!("canvasConvert"));
            lists.insert("id".into(), json!(id));
            lists.insert("version".into(), json!(next_ver));
            lists.insert("from".into(), from_ver);
            lists.insert("detail".into(), detail);
            let events = if next_ver > prev_head {
                vec![event_changed(), event_version(&id, next_ver)]
            } else {
                Vec::new()
            };
            Ok((Value::Object(lists), events))
        }
        ParsedRequest::Export {
            id,
            version,
            format,
            sheet,
        } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let result = export::handle_export(profile, &conn, &ctx, &id, version, &format, sheet)?;
            Ok((result, Vec::new()))
        }
        ParsedRequest::OpenFrame {
            id,
            inline,
            prefer_static,
            version,
            path,
            theme,
            locale,
            legacy_page,
        } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let head = db::get_found_version(
                &conn,
                &id,
                None,
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            )?;
            let found = match version {
                None => head.clone(),
                Some(v) => db::get_found_version(
                    &conn,
                    &id,
                    Some(v),
                    ctx.account_id.as_deref(),
                    &ctx.legacy_owners,
                )?,
            };
            let kind = classify_kind(
                head.type_info.as_ref().map(|t| t.name.as_str()),
                head.version.pages,
                head.files.iter().any(|f| f.path == CANVAS_FILE),
            );
            if inline
                && prefer_static
                && kind == "web"
                && legacy_page.is_none()
                && found.type_info.is_none()
                && found.files.len() == 1
                && !db::is_strict_artifact(&conn, &id, head.artifact.head)?
            {
                let target_path = match path.as_deref() {
                    Some(p) if found.files.iter().any(|f| f.path == p) => p.to_owned(),
                    _ => {
                        if found.files.iter().any(|f| f.path == ARTIFACT_ENTRY) {
                            ARTIFACT_ENTRY.to_owned()
                        } else {
                            found
                                .files
                                .iter()
                                .find(|f| is_html_path(&f.path))
                                .map(|f| f.path.clone())
                                .unwrap_or_else(|| ARTIFACT_ENTRY.to_owned())
                        }
                    }
                };
                let entry = found
                    .files
                    .iter()
                    .find(|f| f.path == target_path)
                    .ok_or("not_found")?;
                if entry.size.max(0) as usize <= MAX_HTML_INSPECT_CHARS
                    && let Ok(bytes) =
                        read_content_bytes(profile, &entry.hash, MAX_HTML_INSPECT_CHARS)
                {
                    let source_text = decode_utf8_ignore_bom(&bytes);
                    match html_preview_mode(&target_path, &source_text) {
                        HtmlPreviewMode::Static => {
                            return Ok((
                                json!({
                                    "action": "openFrame",
                                    "artifactId": id,
                                    "version": found.version.version.max(1),
                                    "path": target_path,
                                    "staticHtml": source_text,
                                }),
                                Vec::new(),
                            ));
                        }
                        HtmlPreviewMode::Interactive => {
                            return Ok((
                                json!({
                                    "action": "openFrame",
                                    "artifactId": id,
                                    "version": found.version.version.max(1),
                                    "path": target_path,
                                    "staticHtml": source_text,
                                    "hasScript": true,
                                }),
                                Vec::new(),
                            ));
                        }
                        HtmlPreviewMode::Browser => {}
                    }
                }
            }
            let reply = frame::handle_open_frame(
                profile,
                &conn,
                &ctx,
                &head,
                &found,
                kind,
                inline,
                path.as_deref(),
                &theme,
                &locale,
                legacy_page,
            )?;
            Ok((reply, Vec::new()))
        }
        ParsedRequest::Import { path, project } => {
            let mut conn = db::open_write_if_exists(profile)?;
            if let Some(ref mut c) = conn {
                db::claim_legacy_owners(c, &ctx.legacy_owners)?;
            }
            let (resp, imported) =
                project_fs::handle_import(profile, &mut conn, &ctx, &path, project.as_deref())?;
            let events = if imported {
                vec![event_changed()]
            } else {
                Vec::new()
            };
            Ok((resp, events))
        }
        ParsedRequest::Runtime {
            artifact_id,
            message,
            stream: _,
        } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            runtime::handle_runtime(profile, &conn, &ctx, projects, &artifact_id, &message)
        }
        ParsedRequest::PrepareCapture {
            id,
            thread,
            version,
            path,
            theme,
            locale,
            width,
            height,
            legacy_page,
        } => {
            let Some(conn) = db::open_read(profile)? else {
                return Err("not_found");
            };
            let reply = frame::handle_prepare_capture(
                profile,
                &conn,
                &ctx,
                &id,
                thread,
                version,
                path.as_deref(),
                &theme,
                &locale,
                width,
                height,
                legacy_page,
            )?;
            Ok((reply, Vec::new()))
        }
        ParsedRequest::Consent { request_id, allow } => runtime::handle_consent(&request_id, allow),
    }
}

fn handle_without_profile(
    req: &ParsedRequest,
    projects: &[(String, String)],
) -> Result<Value, &'static str> {
    match req {
        ParsedRequest::List => Ok(json!({
            "action": "list",
            "items": [],
            "deleted": [],
            "hiddenIds": [],
            "hiddenCount": 0,
            "itemsTruncated": false,
            "deletedTruncated": false,
        })),
        ParsedRequest::Hidden => Ok(json!({
            "action": "hidden",
            "ids": [],
            "count": 0,
        })),
        ParsedRequest::Consents => Ok(json!({
            "action": "consents",
            "rows": [],
        })),
        ParsedRequest::RevokeConsent { id } => Ok(json!({
            "action": "revokeConsent",
            "id": id,
            "rows": [],
        })),
        ParsedRequest::Unwatch { id } => Ok(json!({ "action": "unwatch", "id": id })),
        ParsedRequest::OfficeSummary { project_path, path } => {
            if !is_authorized_project(project_path, projects) {
                return Err("project_unavailable");
            }
            project_fs::handle_office_summary(project_path, path)
        }
        ParsedRequest::Consent { request_id, allow } => {
            runtime::handle_consent(request_id, *allow).map(|(v, _)| v)
        }
        _ => Err("not_found"),
    }
}

fn event_changed() -> Value {
    json!({ "event": "changed" })
}

fn event_version(id: &str, version: i64) -> Value {
    json!({ "event": "version", "id": id, "version": version })
}

fn event_seen(id: &str, version: i64) -> Value {
    json!({ "event": "seen", "id": id, "version": version })
}

fn event_comments(id: &str) -> Value {
    json!({ "event": "comments", "id": id })
}

fn event_consents_changed() -> Value {
    json!({ "event": "consentsChanged" })
}

fn open_write_checked(
    profile: &Path,
    legacy_owners: &HashMap<String, String>,
) -> Result<Connection, &'static str> {
    let mut conn = db::open_write(profile)?;
    db::claim_legacy_owners(&mut conn, legacy_owners)?;
    Ok(conn)
}

fn is_authorized_project(project_path: &str, projects: &[(String, String)]) -> bool {
    !project_path.is_empty() && projects.iter().any(|(p, _)| p == project_path)
}

pub(crate) fn step_document(
    profile: &Path,
    project: &str,
    session: &str,
    id: &str,
) -> Result<super::workflows::execution::DocumentRef, &'static str> {
    if !is_artifact_id(id) || !check_profile_ready_for_local(profile)? {
        return Err("invalid_request");
    }
    let ctx = ProfileContext::load(profile, &[])?;
    let conn = db::open_read(profile)?.ok_or("not_found")?;
    let doc = db::get_found_version(
        &conn,
        id,
        None,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    if doc.artifact.project != project
        || doc.artifact.session_id != session
        || doc.artifact.deleted_at.is_some()
        || doc.version.author.as_deref() != Some(session)
        || !doc
            .type_info
            .is_some_and(|info| info.name == "document" && info.format == 1)
    {
        return Err("not_found");
    }
    Ok(super::workflows::execution::DocumentRef {
        artifact_id: id.to_owned(),
        version: doc.version.version,
        title: doc.artifact.title,
    })
}

/// Store a structured workflow hand-in as an agent-authored Markdown version.
pub fn create_step_document(
    profile: &Path,
    project: &str,
    session: &str,
    title: &str,
    content: &str,
    projects: &[(String, String)],
    sessions: &[(String, String)],
) -> Result<String, &'static str> {
    if !check_profile_ready_for_local(profile)? || !is_authorized_project(project, projects) {
        return Err("project_unavailable");
    }
    let ctx = ProfileContext::load(profile, sessions)?;
    if !ctx.sessions_meta.contains_key(session) {
        return Err("invalid_session_id");
    }
    let title = title.trim();
    if title.is_empty()
        || title.chars().any(char::is_control)
        || longer_codepoints(title, ARTIFACT_TITLE_CHARS)
        || content.trim().is_empty()
        || content.len() > MAX_DOCUMENT_BYTES
        || content.contains('\0')
    {
        return Err("invalid_request");
    }
    check_document_for_write(content, &HashSet::new())?;
    let mut conn = open_write_checked(profile, &ctx.legacy_owners)?;
    let at = now_ms();
    let id = new_artifact_id(at)?;
    db::create_artifact(
        &mut conn,
        profile,
        &id,
        project,
        session,
        title,
        &[(DOCUMENT_ENTRY.to_owned(), content.as_bytes().to_vec())],
        1,
        None,
        Some(&ArtifactTypeInfo {
            name: "document".to_owned(),
            format: 1,
        }),
        at,
        ctx.account_id.as_deref(),
    )?;
    Ok(id)
}

fn decode_utf8_ignore_bom(bytes: &[u8]) -> String {
    let slice = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    String::from_utf8_lossy(slice).into_owned()
}

fn project_summary(row: &ArtifactListingRow, ctx: &ProfileContext) -> Option<Value> {
    if !is_artifact_id(&row.id) {
        return None;
    }
    let kind = classify_kind(row.type_name.as_deref(), row.pages, row.canvas);
    let scratch = ctx.is_scratch(&row.project);
    let (project, project_name) = if !scratch
        && !row.project.is_empty()
        && utf16_len(&row.project) <= MAX_PROJECT_CHARS
        && !has_control_chars(&row.project)
    {
        (
            Some(row.project.clone()),
            Some(folder_basename(&row.project)),
        )
    } else {
        (None, None)
    };
    let project_file = if !scratch {
        ctx.project_files.synced.get(&row.id).cloned()
    } else {
        None
    };
    let office_file = if !scratch {
        ctx.project_files
            .office
            .get(&row.id)
            .cloned()
            .unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let raw_session_id = if row.shown_under != NO_SESSION
        && utf16_len(&row.shown_under) <= 256
        && !has_control_chars(&row.shown_under)
    {
        Some(row.shown_under.clone())
    } else {
        None
    };
    let session_meta = raw_session_id
        .as_deref()
        .and_then(|sid| ctx.sessions_meta.get(sid));
    let session_title = session_meta.and_then(|m| m.title.clone());
    let agent_id = session_meta.and_then(|m| m.agent_id.clone());
    let version = row.head.max(1);
    let deleted_at = row.deleted_at.filter(|&v| v >= 0);
    let seen = row.seen.filter(|&v| v >= 0);
    let unseen = deleted_at.is_none() && seen.is_none_or(|s| s < version);
    let title = {
        let cleaned = sanitize_line(&row.title, ARTIFACT_TITLE_CHARS);
        if cleaned.is_empty() {
            "Untitled artifact".to_owned()
        } else {
            cleaned
        }
    };

    Some(json!({
        "id": row.id,
        "title": title,
        "kind": kind,
        "project": project,
        "projectName": project_name,
        "projectFile": project_file,
        "officeFile": office_file,
        "scratch": scratch,
        "sessionId": raw_session_id,
        "sessionTitle": session_title,
        "agentId": agent_id,
        "version": version,
        "pages": row.pages.max(0),
        "canvas": row.canvas,
        "files": row.files.max(0),
        "size": row.size.max(0),
        "createdAt": row.created_at.max(0),
        "updatedAt": row.updated_at.max(0),
        "deletedAt": deleted_at,
        "unseen": unseen,
        "seen": seen,
        "editing": false,
        "supported": true,
    }))
}

fn fetch_lists_from_conn(
    conn: Option<&Connection>,
    ctx: &ProfileContext,
) -> Result<Map<String, Value>, &'static str> {
    let Some(c) = conn else {
        let mut m = Map::new();
        m.insert("items".into(), json!([]));
        m.insert("deleted".into(), json!([]));
        m.insert("hiddenIds".into(), json!([]));
        m.insert("hiddenCount".into(), json!(0));
        m.insert("itemsTruncated".into(), json!(false));
        m.insert("deletedTruncated".into(), json!(false));
        return Ok(m);
    };
    let raw_active = db::list_artifacts(c, ctx.account_id.as_deref(), &ctx.legacy_owners, false)?;
    let raw_deleted = db::list_artifacts(c, ctx.account_id.as_deref(), &ctx.legacy_owners, true)?;
    let hidden_ids = db::hidden_ids(c, ctx.account_id.as_deref(), &ctx.legacy_owners)?;

    let items_truncated = raw_active.len() > MAX_ARTIFACTS;
    let deleted_truncated = raw_deleted.len() > MAX_ARTIFACTS;

    let mut items = Vec::new();
    let mut seen_active = HashSet::new();
    for row in raw_active.iter().take(MAX_ARTIFACTS) {
        if row.deleted_at.is_some() || !seen_active.insert(row.id.as_str()) {
            continue;
        }
        if let Some(projected) = project_summary(row, ctx) {
            items.push(projected);
        }
    }

    let mut deleted = Vec::new();
    let mut seen_deleted = HashSet::new();
    for row in raw_deleted.iter().take(MAX_ARTIFACTS) {
        if row.deleted_at.is_none() || !seen_deleted.insert(row.id.as_str()) {
            continue;
        }
        if let Some(projected) = project_summary(row, ctx) {
            deleted.push(projected);
        }
    }

    let hidden_count = hidden_ids.len();
    let mut out = Map::new();
    out.insert("items".into(), Value::Array(items));
    out.insert("deleted".into(), Value::Array(deleted));
    out.insert("hiddenIds".into(), json!(hidden_ids));
    out.insert("hiddenCount".into(), json!(hidden_count));
    out.insert("itemsTruncated".into(), json!(items_truncated));
    out.insert("deletedTruncated".into(), json!(deleted_truncated));
    Ok(out)
}

fn project_consent_row(row: &ConsentDbRow, ctx: &ProfileContext, admin: bool) -> Value {
    let project = if !row.project.is_empty()
        && utf16_len(&row.project) <= MAX_PROJECT_CHARS
        && !has_control_chars(&row.project)
    {
        Some(row.project.clone())
    } else {
        None
    };
    let project_name = project.as_deref().map(folder_basename);
    let title = {
        let cleaned = sanitize_line(&row.title, ARTIFACT_TITLE_CHARS);
        if cleaned.is_empty() {
            "Untitled artifact".to_owned()
        } else {
            cleaned
        }
    };
    let agent = if !admin && row.capabilities.iter().any(|c| c == "sample") {
        ctx.sample_agent_name(&row.project)
    } else {
        None
    };
    json!({
        "artifactId": row.id,
        "title": title,
        "project": project,
        "projectName": project_name,
        "capabilities": row.capabilities,
        "agent": agent,
    })
}

fn build_comment_anchor(
    kind: &str,
    head_version: i64,
    input: Option<&ParsedCommentAnchorInput>,
) -> CommentAnchor {
    let anchor_path = if kind == "document" {
        DOCUMENT_ENTRY.to_owned()
    } else if (kind == "canvas" || kind == "web")
        && let Some(pf) = input.and_then(|i| i.page_file.as_deref())
    {
        pf.to_owned()
    } else {
        ARTIFACT_ENTRY.to_owned()
    };
    let supports_offset = matches!(kind, "document" | "web" | "canvas");
    CommentAnchor {
        version: head_version.max(1),
        path: anchor_path,
        page: input.and_then(|i| {
            i.page_number.map(|number| CommentPageRef {
                number,
                name: i.page_name.clone(),
            })
        }),
        offset: if supports_offset {
            input.and_then(|i| i.offset)
        } else {
            None
        },
        tag: if supports_offset {
            input.and_then(|i| i.tag.clone())
        } else {
            None
        },
        text: input.map(|i| i.text.clone()).unwrap_or_default(),
        missing: false,
        has_nodes: false,
        raw_extra: None,
    }
}

fn read_and_reanchor_threads(
    profile: &Path,
    conn: &Connection,
    found_head: &FoundVersion,
    ctx: &ProfileContext,
) -> Result<Vec<CommentThreadRow>, &'static str> {
    let mut threads = db::read_threads(
        conn,
        &found_head.artifact.id,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    let head = found_head.artifact.head;
    let mut moved: Vec<(String, CommentAnchor)> = Vec::new();

    if threads
        .iter()
        .any(|t| t.anchor.has_nodes && t.anchor.version != head)
    {
        let diagram_text = found_head
            .files
            .iter()
            .find(|f| f.path == DIAGRAM_ENTRY)
            .and_then(|f| read_content_bytes(profile, &f.hash, MAX_STRUCTURED_BYTES).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        moved.extend(reanchor_node_threads(
            diagram_text.as_deref(),
            head,
            &mut threads,
        ));
    }

    let has_stale = threads
        .iter()
        .any(|t| !t.anchor.has_nodes && t.anchor.offset.is_some() && t.anchor.version != head);
    if !has_stale {
        if !moved.is_empty()
            && let Ok(mut wconn) = db::open_write(profile)
        {
            let _ = db::reanchor_threads(
                &mut wconn,
                &found_head.artifact.id,
                &moved,
                ctx.account_id.as_deref(),
            );
        }
        return Ok(threads);
    }

    // Resolve frames set if canvas.json exists on an untyped artifact.
    let frames: Option<HashSet<String>> = if found_head.type_info.is_none()
        && let Some(cf) = found_head.files.iter().find(|f| f.path == CANVAS_FILE)
        && let Ok(bytes) = read_content_bytes(profile, &cf.hash, MAX_INLINE_FILE_BYTES)
        && let Ok(Value::Object(doc)) = serde_json::from_slice::<Value>(&bytes)
        && let Some(pages) = doc.get("pages").and_then(Value::as_array)
    {
        Some(
            pages
                .iter()
                .filter_map(|p| p.get("file").and_then(Value::as_str).map(ToOwned::to_owned))
                .collect(),
        )
    } else {
        None
    };

    let mut text_cache: HashMap<String, Option<String>> = HashMap::new();
    for thread in &mut threads {
        if thread.anchor.has_nodes {
            continue;
        }
        let Some(old_offset) = thread.anchor.offset else {
            continue;
        };
        if thread.anchor.version == head {
            continue;
        }
        let path = thread.anchor.path.clone();
        let text_opt = text_cache
            .entry(path.clone())
            .or_insert_with(|| {
                if let Some(ref fset) = frames
                    && !fset.contains(&path)
                {
                    return None;
                }
                let f = found_head.files.iter().find(|item| item.path == path)?;
                let bytes = read_content_bytes(profile, &f.hash, MAX_INLINE_FILE_BYTES).ok()?;
                Some(String::from_utf8_lossy(&bytes).into_owned())
            })
            .clone();

        if text_opt.is_some()
            && path != DOCUMENT_ENTRY
            && matches!(thread.anchor.tag.as_deref(), Some("body" | "html"))
        {
            thread.anchor.version = head;
            thread.anchor.missing = false;
            moved.push((thread.id.clone(), thread.anchor.clone()));
            continue;
        }

        let tag_str = thread.anchor.tag.as_deref().unwrap_or("");
        let new_offset = match text_opt.as_deref() {
            None => None,
            Some(text) if path == DOCUMENT_ENTRY => {
                find_document_anchor(text, old_offset, tag_str, &thread.anchor.text)
            }
            Some(text) => find_html_anchor(
                text,
                old_offset,
                tag_str,
                &thread.anchor.text,
                thread.anchor.page.as_ref().map(|p| p.number),
            ),
        };
        let kept = new_offset.is_none()
            && path != DOCUMENT_ENTRY
            && thread.anchor.text.is_empty()
            && text_opt.as_deref().is_some_and(|text| {
                html::byte_offset_of_utf16(text, old_offset as usize)
                    .and_then(|b| start_tag_at(text, b))
                    .is_some_and(|st| st.name == tag_str)
            });

        thread.anchor.version = head;
        if let Some(off) = new_offset {
            thread.anchor.offset = Some(off);
            thread.anchor.missing = false;
        } else if kept {
            thread.anchor.missing = false;
        } else {
            thread.anchor.missing = true;
        }
        moved.push((thread.id.clone(), thread.anchor.clone()));
    }

    if !moved.is_empty()
        && let Ok(mut wconn) = db::open_write(profile)
    {
        let _ = db::reanchor_threads(
            &mut wconn,
            &found_head.artifact.id,
            &moved,
            ctx.account_id.as_deref(),
        );
    }
    Ok(threads)
}

fn handle_read(
    profile: &Path,
    ctx: &ProfileContext,
    projects: &[(String, String)],
    id: &str,
    version: Option<i64>,
    mark_seen: bool,
) -> Result<(Value, Vec<Value>), &'static str> {
    let Some(conn) = db::open_read(profile)? else {
        return Err("not_found");
    };
    let (detail, seen_event) =
        build_detail(profile, &conn, ctx, projects, id, version, mark_seen, true)?;
    let events = seen_event.into_iter().collect();
    Ok((json!({ "action": "read", "detail": detail }), events))
}

#[allow(clippy::too_many_arguments)]
fn build_detail(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    projects: &[(String, String)],
    id: &str,
    version: Option<i64>,
    mark_seen: bool,
    allow_seen_write: bool,
) -> Result<(Value, Option<Value>), &'static str> {
    let found = db::get_found_version(
        conn,
        id,
        version,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    let found_head = if version.is_none() || found.version.version == found.artifact.head {
        found.clone()
    } else {
        db::get_found_version(
            conn,
            id,
            None,
            ctx.account_id.as_deref(),
            &ctx.legacy_owners,
        )?
    };

    let raw_versions = db::get_versions(conn, id, ctx.account_id.as_deref(), &ctx.legacy_owners)?;
    let shown_version = found.version.version.max(1);
    let versions_truncated = raw_versions.len() > MAX_VERSIONS;
    let versions: Vec<Value> = raw_versions
        .iter()
        .take(MAX_VERSIONS)
        .map(|v| {
            let note = v
                .note
                .as_deref()
                .map(|n| sanitize_line(n, 300))
                .filter(|n| !n.is_empty());
            json!({
                "version": v.version.max(1),
                "createdAt": v.created_at.max(0),
                "byAgent": v.author.as_deref().is_some_and(|a| !a.trim().is_empty()),
                "note": note,
                "size": v.size.max(0),
            })
        })
        .collect();

    let files_truncated = found.files.len() > MAX_FILES;
    let files: Vec<Value> = found
        .files
        .iter()
        .take(MAX_FILES)
        .filter_map(|f| {
            let p = sanitize_line(&f.path, 260);
            if p.is_empty() {
                return None;
            }
            Some(json!({
                "path": p,
                "size": f.size.max(0),
                "type": artifact_file_type(&f.path),
            }))
        })
        .collect();

    let head_canvas = found_head.files.iter().any(|f| f.path == CANVAS_FILE);
    let listing_row = ArtifactListingRow {
        id: found.artifact.id.clone(),
        title: found.artifact.title.clone(),
        project: found.artifact.project.clone(),
        shown_under: found_head
            .version
            .author
            .clone()
            .unwrap_or_else(|| found.artifact.session_id.clone()),
        head: found.artifact.head,
        pages: found_head.version.pages,
        canvas: head_canvas,
        files: found_head.files.len() as i64,
        size: found_head.version.size,
        created_at: found.artifact.created_at,
        updated_at: found.artifact.updated_at,
        deleted_at: found.artifact.deleted_at,
        seen: found.artifact.seen,
        type_name: found_head.type_info.as_ref().map(|t| t.name.clone()),
    };
    let mut summary = project_summary(&listing_row, ctx).ok_or("request_failed")?;

    let latest_version = found.artifact.head.max(shown_version).max(
        raw_versions
            .first()
            .map(|v| v.version)
            .unwrap_or(shown_version),
    );
    let is_latest = version.is_none() || shown_version >= latest_version;

    // Build safe content projection.
    let content_val = read_safe_content(profile, &found, &summary, projects, is_latest)?;

    // Version changes comparison.
    let prev_version = raw_versions
        .iter()
        .find(|v| v.version < shown_version)
        .map(|v| v.version);
    let (compare_from, compare_to) = if shown_version < latest_version {
        (Some(shown_version), latest_version)
    } else {
        (prev_version, shown_version)
    };
    let (changes, changes_error) = match compare_from {
        Some(from_v) if from_v < compare_to => {
            let before_res = db::get_found_version(
                conn,
                id,
                Some(from_v),
                ctx.account_id.as_deref(),
                &ctx.legacy_owners,
            );
            let after_res = if compare_to == found.version.version {
                Ok(found.clone())
            } else {
                db::get_found_version(
                    conn,
                    id,
                    Some(compare_to),
                    ctx.account_id.as_deref(),
                    &ctx.legacy_owners,
                )
            };
            match (before_res, after_res) {
                (Ok(b), Ok(a)) => compute_version_changes(profile, &b, &a),
                _ => (Value::Null, json!("request_failed")),
            }
        }
        _ => (Value::Null, Value::Null),
    };

    // Position (active artifacts only).
    let position = if found.artifact.deleted_at.is_none() {
        read_local_position(profile, id).ok().flatten()
    } else {
        None
    };

    // Comments.
    let (comments_val, comments_truncated, comments_error) =
        match read_and_reanchor_threads(profile, conn, &found_head, ctx) {
            Ok(raw_threads) => {
                let trunc = raw_threads.len() > MAX_THREADS;
                let list: Vec<Value> = raw_threads
                    .iter()
                    .take(MAX_THREADS)
                    .filter_map(sanitize_thread_wire)
                    .collect();
                (Value::Array(list), trunc, Value::Null)
            }
            Err(code) => (Value::Null, false, json!(code)),
        };

    // Mark seen if requested on an active latest read; emit `seen` only when it advances forward.
    let mut seen_event = None;
    if mark_seen
        && allow_seen_write
        && found.artifact.deleted_at.is_none()
        && shown_version >= found.artifact.head
        && let Ok(mut wconn) = db::open_write(profile)
        && let Ok((seen_now, changed)) =
            db::see_artifact(&mut wconn, id, shown_version, ctx.account_id.as_deref())
    {
        let seen_val = seen_now.filter(|&v| v >= 1).unwrap_or(shown_version);
        if let Some(obj) = summary.as_object_mut() {
            obj.insert("seen".into(), json!(seen_val));
            obj.insert("unseen".into(), json!(seen_val < latest_version));
        }
        if changed && let Some(v) = seen_now.filter(|&v| v >= 1) {
            seen_event = Some(event_seen(id, v));
        }
    }

    if let Some(obj) = summary.as_object_mut() {
        obj.insert("version".into(), json!(latest_version));
    }

    let detail_title = {
        let cleaned = sanitize_line(&found.artifact.title, ARTIFACT_TITLE_CHARS);
        if cleaned.is_empty() {
            summary
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Untitled artifact")
                .to_owned()
        } else {
            cleaned
        }
    };

    Ok((
        json!({
            "summary": summary,
            "version": shown_version,
            "latestVersion": latest_version,
            "title": detail_title,
            "files": files,
            "filesTruncated": files_truncated,
            "content": content_val,
            "versions": versions,
            "versionsTruncated": versions_truncated,
            "changes": changes,
            "changesError": changes_error,
            "comments": comments_val,
            "commentsTruncated": comments_truncated,
            "commentsError": comments_error,
            "position": position,
        }),
        seen_event,
    ))
}

fn read_safe_content(
    profile: &Path,
    found: &FoundVersion,
    summary: &Value,
    projects: &[(String, String)],
    is_latest: bool,
) -> Result<Value, &'static str> {
    if let Some(ti) = &found.type_info {
        match ti.name.as_str() {
            "document" => {
                let image_count = found
                    .files
                    .iter()
                    .filter(|f| is_image_path(&f.path))
                    .count();
                let Some(entry) = found.files.iter().find(|f| f.path == DOCUMENT_ENTRY) else {
                    return Ok(json!({ "kind": "empty", "reason": "missing_entry" }));
                };
                if entry.size.max(0) as usize > MAX_DOCUMENT_BYTES {
                    return Ok(json!({
                        "kind": "tooLarge",
                        "size": entry.size.max(0),
                        "maxBytes": MAX_DOCUMENT_BYTES,
                    }));
                }
                let bytes = match read_content_bytes(profile, &entry.hash, MAX_DOCUMENT_BYTES) {
                    Ok(b) => b,
                    Err("text_too_long") => {
                        return Ok(json!({
                            "kind": "tooLarge",
                            "size": entry.size.max(0),
                            "maxBytes": MAX_DOCUMENT_BYTES,
                        }));
                    }
                    Err(e) => return Err(e),
                };
                let raw_text = String::from_utf8_lossy(&bytes);
                let (markdown, truncated) = sanitize_multiline(&raw_text, MAX_PREVIEW_CHARS);
                let anchors = extract_document_anchors(&markdown);
                let images = extract_document_images(&markdown, &found.files);
                let scratch = summary.get("scratch").and_then(Value::as_bool) == Some(true);
                let project = summary.get("project").and_then(Value::as_str);
                let can_save =
                    !scratch && project.is_some_and(|p| is_authorized_project(p, projects));
                let suggested_save_path = if can_save {
                    summary
                        .get("projectFile")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            let t = sanitize_line(&found.artifact.title, ARTIFACT_TITLE_CHARS);
                            let base = if t.is_empty() {
                                summary
                                    .get("title")
                                    .and_then(Value::as_str)
                                    .unwrap_or("document")
                            } else {
                                &t
                            };
                            Some(document_file_name(base))
                        })
                } else {
                    None
                };
                return Ok(json!({
                    "kind": "document",
                    "markdown": markdown,
                    "truncated": truncated,
                    "imageCount": image_count,
                    "images": images,
                    "anchors": anchors,
                    "suggestedSavePath": suggested_save_path,
                }));
            }
            "slides" => {
                let Some(entry) = found.files.iter().find(|f| f.path == SLIDES_ENTRY) else {
                    return Ok(json!({ "kind": "empty", "reason": "missing_entry" }));
                };
                if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
                    return Ok(json!({
                        "kind": "tooLarge",
                        "size": entry.size.max(0),
                        "maxBytes": MAX_STRUCTURED_BYTES,
                    }));
                }
                let bytes = match read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES) {
                    Ok(b) => b,
                    Err("text_too_long") => {
                        return Ok(json!({
                            "kind": "tooLarge",
                            "size": entry.size.max(0),
                            "maxBytes": MAX_STRUCTURED_BYTES,
                        }));
                    }
                    Err(e) => return Err(e),
                };
                return Ok(extract_slides_content(
                    &String::from_utf8_lossy(&bytes),
                    &found.files,
                ));
            }
            "sheet" => {
                let Some(entry) = found.files.iter().find(|f| f.path == SHEET_ENTRY) else {
                    return Ok(json!({ "kind": "empty", "reason": "missing_entry" }));
                };
                if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
                    return Ok(json!({
                        "kind": "tooLarge",
                        "size": entry.size.max(0),
                        "maxBytes": MAX_STRUCTURED_BYTES,
                    }));
                }
                let bytes = match read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES) {
                    Ok(b) => b,
                    Err("text_too_long") => {
                        return Ok(json!({
                            "kind": "tooLarge",
                            "size": entry.size.max(0),
                            "maxBytes": MAX_STRUCTURED_BYTES,
                        }));
                    }
                    Err(e) => return Err(e),
                };
                return Ok(extract_sheet_content(&String::from_utf8_lossy(&bytes)));
            }
            "diagram" => {
                let Some(entry) = found.files.iter().find(|f| f.path == DIAGRAM_ENTRY) else {
                    return Ok(json!({ "kind": "empty", "reason": "missing_entry" }));
                };
                if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
                    return Ok(json!({
                        "kind": "tooLarge",
                        "size": entry.size.max(0),
                        "maxBytes": MAX_STRUCTURED_BYTES,
                    }));
                }
                let bytes = match read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES) {
                    Ok(b) => b,
                    Err("text_too_long") => {
                        return Ok(json!({
                            "kind": "tooLarge",
                            "size": entry.size.max(0),
                            "maxBytes": MAX_STRUCTURED_BYTES,
                        }));
                    }
                    Err(e) => return Err(e),
                };
                return Ok(diagram::diagram_preview(
                    &String::from_utf8_lossy(&bytes),
                    MAX_STRUCTURED_BYTES,
                    MAX_PREVIEW_CHARS,
                ));
            }
            _ => {
                return Ok(json!({
                    "kind": "unsupported",
                    "artifactKind": "unknown",
                    "reason": "unsupported_type",
                }));
            }
        }
    }

    let is_canvas = summary.get("kind").and_then(Value::as_str) == Some("canvas")
        || summary.get("canvas").and_then(Value::as_bool) == Some(true)
        || found.files.iter().any(|f| f.path == CANVAS_FILE);
    if is_canvas {
        return read_canvas_overview(profile, found, is_latest);
    }

    Ok(extract_web_overview(profile, found))
}
