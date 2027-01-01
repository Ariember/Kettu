//! Pure-Rust local runtime dispatcher (`runtime`) and consent answering (`consent`).
//!
//! Covers local `db` (SQLite `artifact_data`), consented read-only `files` (bounded to the
//! authorized project folder, excluding `.git` and escaping symlinks), and `content` (`write`)
//! capabilities without requiring a Node sidecar.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::content::check_document_for_write;
use super::db;
use super::parse::safe_i64;
use super::state::{ProfileContext, now_ms};
use super::types::*;
use super::validate::{parse_deck_validate, parse_diagram_validate, parse_workbook_validate};

const RUNTIME_MESSAGE_BYTES: usize = 1_048_576;
const MAX_PROJECT_PATH_CHARS: usize = 4_096;
const LIST_ENTRIES: usize = 5_000;
const DB_OPS: &[&str] = &[
    "get",
    "set",
    "update",
    "delete",
    "list",
    "query",
    "collections",
    "watch",
];
const FILES_OPS: &[&str] = &["list", "read"];
const CONTENT_OPS: &[&str] = &["write"];

fn error_answer(v: i64, id: &str, code: &str, message: &str) -> Value {
    json!({
        "v": v,
        "id": id,
        "ok": false,
        "error": { "code": code, "message": message },
    })
}

fn ok_answer(v: i64, id: &str, value: Value) -> Value {
    json!({ "v": v, "id": id, "ok": true, "value": value })
}

fn is_valid_collection(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn is_valid_doc_id(s: &str) -> bool {
    !s.is_empty() && utf16_len(s) <= 128 && !has_control_chars(s)
}

fn project_path_problem(value: &str) -> Option<&'static str> {
    if value.is_empty() {
        return None;
    }
    if utf16_len(value) > MAX_PROJECT_PATH_CHARS {
        return Some("too_long");
    }
    if value.starts_with('/') {
        return Some("leading_slash");
    }
    for ch in value.chars() {
        let c = ch as u32;
        if c < 0x20 || c == 0x7f || ch == '\\' || ch == ':' {
            return Some("refused_char");
        }
    }
    for seg in value.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.ends_with('.') || seg.ends_with(' ') {
            return Some("bad_segment");
        }
        if seg.eq_ignore_ascii_case(".git") {
            return Some("git");
        }
    }
    None
}

fn resolve_in_project(
    project: &str,
    wanted: &str,
) -> Result<Option<(PathBuf, String)>, (&'static str, &'static str)> {
    if project_path_problem(wanted).is_some() {
        return Err(("invalid", "The path is invalid."));
    }
    let Ok(root) = fs::canonicalize(project) else {
        return Ok(None);
    };
    let target = if wanted.is_empty() {
        root.clone()
    } else {
        let mut p = root.clone();
        for seg in wanted.split('/') {
            p.push(seg);
        }
        p
    };
    let Ok(real) = fs::canonicalize(&target) else {
        return Ok(None);
    };
    let Ok(rel) = real.strip_prefix(&root) else {
        return Ok(None);
    };
    let mut parts = Vec::new();
    for comp in rel.components() {
        let Some(s) = comp.as_os_str().to_str() else {
            return Ok(None);
        };
        if s.eq_ignore_ascii_case(".git") {
            return Ok(None);
        }
        parts.push(s);
    }
    let relative = parts.join("/");
    Ok(Some((real, relative)))
}

fn files_call(
    project: &str,
    op: &str,
    args: &Value,
) -> Result<Value, (&'static str, &'static str)> {
    let obj = args.as_object();
    let raw_path = match obj.and_then(|o| o.get("path")) {
        None if op == "list" => "",
        Some(v) => v.as_str().ok_or(("invalid", "path must be text."))?,
        None => return Err(("invalid", "path must be text.")),
    };
    let wanted = raw_path.trim_start_matches("./").trim_end_matches('/');

    if op == "list" {
        let Some((real, rel_dir)) = resolve_in_project(project, wanted)? else {
            return Err(("not_found", "The project folder cannot be read."));
        };
        let read_dir =
            fs::read_dir(&real).map_err(|_| ("not_found", "The project folder cannot be read."))?;
        let mut entries: Vec<(bool, String, Value)> = Vec::new();
        for item in read_dir {
            if entries.len() >= LIST_ENTRIES {
                break;
            }
            let Ok(dirent) = item else {
                continue;
            };
            let Some(name) = dirent.file_name().to_str().map(ToOwned::to_owned) else {
                continue;
            };
            if name.eq_ignore_ascii_case(".git") || project_path_problem(&name).is_some() {
                continue;
            }
            let rel = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            let Ok(Some((resolved_path, _))) = resolve_in_project(project, &rel) else {
                continue;
            };
            let Ok(meta) = fs::metadata(&resolved_path) else {
                continue;
            };
            if !meta.is_file() && !meta.is_dir() {
                continue;
            }
            let is_dir = meta.is_dir();
            entries.push((
                !is_dir,
                name.clone(),
                json!({
                    "name": name,
                    "path": rel,
                    "type": if is_dir { "folder" } else { "file" },
                    "size": if is_dir { 0 } else { meta.len() },
                }),
            ));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        return Ok(Value::Array(
            entries.into_iter().map(|(_, _, v)| v).collect(),
        ));
    }

    if op != "read" {
        return Err(("unsupported", "files does not support this operation."));
    }
    if wanted.is_empty() {
        return Err(("invalid", "Give the path of a file."));
    }
    let as_mode = match obj.and_then(|o| o.get("as")) {
        None => "text",
        Some(v) => match v.as_str() {
            Some("text") => "text",
            Some("base64") => "base64",
            _ => return Err(("invalid", "as must be text or base64.")),
        },
    };
    let Some((real, _)) = resolve_in_project(project, wanted)? else {
        return Err(("not_found", "The file cannot be read."));
    };
    let mut file = File::open(&real).map_err(|_| ("not_found", "The file cannot be read."))?;
    let meta = file
        .metadata()
        .map_err(|_| ("not_found", "The file cannot be read."))?;
    if !meta.is_file() {
        return Err(("invalid", "The path is not a file."));
    }
    if meta.len() > MAX_DISK_FILE_BYTES as u64 {
        return Err(("too_large", "The file is larger than 20 MiB."));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let mut limited = Read::by_ref(&mut file).take(MAX_DISK_FILE_BYTES as u64 + 1);
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| ("failed", "The file could not be read."))?;
    if bytes.len() > MAX_DISK_FILE_BYTES {
        return Err(("too_large", "The file is larger than 20 MiB."));
    }
    let mime = artifact_file_type(wanted);
    if as_mode == "base64" {
        Ok(json!({
            "path": wanted,
            "size": bytes.len(),
            "type": mime,
            "base64": STANDARD.encode(&bytes),
        }))
    } else {
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| ("invalid", "The file is not UTF-8 text; read it as bytes."))?;
        Ok(json!({
            "path": wanted,
            "size": bytes.len(),
            "type": mime,
            "text": text,
        }))
    }
}

fn db_call(
    profile: &Path,
    conn: &Connection,
    artifact_id: &str,
    op: &str,
    args: &Value,
) -> Result<Value, (&'static str, &'static str)> {
    let obj = args
        .as_object()
        .ok_or(("invalid", "The arguments must be an object."))?;
    match op {
        "collections" => {
            let cols = db::data_collections(conn, artifact_id)
                .map_err(|_| ("failed", "Could not read collections."))?;
            Ok(json!(cols))
        }
        "get" => {
            let col = obj
                .get("collection")
                .and_then(Value::as_str)
                .filter(|s| is_valid_collection(s))
                .ok_or(("invalid", "Invalid collection name."))?;
            let doc_id = obj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| is_valid_doc_id(s))
                .ok_or(("invalid", "Invalid document id."))?;
            db::data_get(conn, artifact_id, col, doc_id)
                .map(|opt| opt.unwrap_or(Value::Null))
                .map_err(|_| ("failed", "Could not read document."))
        }
        "set" | "update" => {
            let col = obj
                .get("collection")
                .and_then(Value::as_str)
                .filter(|s| is_valid_collection(s))
                .ok_or(("invalid", "Invalid collection name."))?;
            let doc_id = obj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| is_valid_doc_id(s))
                .ok_or(("invalid", "Invalid document id."))?;
            let base = match obj.get("baseVersion") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    safe_i64(v)
                        .filter(|&n| n >= 0)
                        .ok_or(("invalid", "Invalid baseVersion."))?,
                ),
            };
            let val = if op == "set" {
                obj.get("value").ok_or(("invalid", "Missing value."))?
            } else {
                obj.get("patch").ok_or(("invalid", "Missing patch."))?
            };
            let mut wconn =
                db::open_write(profile).map_err(|_| ("failed", "Database unavailable."))?;
            let (id, ver) = db::data_put(
                &mut wconn,
                artifact_id,
                col,
                doc_id,
                val,
                op == "update",
                base,
                now_ms(),
            )
            .map_err(|e| match e {
                "conflict" => ("conflict", "Version conflict."),
                "text_too_long" => ("too_large", "Document exceeds size limit."),
                "invalid_request" => ("invalid", "Invalid document value."),
                _ => ("failed", "Could not store document."),
            })?;
            Ok(json!({ "id": id, "version": ver }))
        }
        "delete" => {
            let col = obj
                .get("collection")
                .and_then(Value::as_str)
                .filter(|s| is_valid_collection(s))
                .ok_or(("invalid", "Invalid collection name."))?;
            let doc_id = obj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| is_valid_doc_id(s))
                .ok_or(("invalid", "Invalid document id."))?;
            let base = match obj.get("baseVersion") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    safe_i64(v)
                        .filter(|&n| n >= 0)
                        .ok_or(("invalid", "Invalid baseVersion."))?,
                ),
            };
            let mut wconn =
                db::open_write(profile).map_err(|_| ("failed", "Database unavailable."))?;
            let deleted = db::data_delete(&mut wconn, artifact_id, col, doc_id, base).map_err(
                |e| match e {
                    "conflict" => ("conflict", "Version conflict."),
                    _ => ("failed", "Could not delete document."),
                },
            )?;
            Ok(json!({ "deleted": deleted }))
        }
        "list" | "query" => {
            let col = obj
                .get("collection")
                .and_then(Value::as_str)
                .filter(|s| is_valid_collection(s))
                .ok_or(("invalid", "Invalid collection name."))?;
            let after = match obj.get("after") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_str()
                        .filter(|s| is_valid_doc_id(s))
                        .ok_or(("invalid", "Invalid cursor."))?,
                ),
            };
            let limit = match obj.get("limit") {
                None | Some(Value::Null) => 50usize,
                Some(v) => safe_i64(v)
                    .filter(|&n| (1..=200).contains(&n))
                    .ok_or(("invalid", "Invalid limit."))? as usize,
            };
            let items = db::data_list(conn, artifact_id, col, after, limit)
                .map_err(|_| ("failed", "Could not list documents."))?;
            Ok(items)
        }
        "watch" => Err(("unsupported", "db.watch streams.")),
        _ => Err(("unsupported", "Unknown db operation.")),
    }
}

fn content_write_call(
    profile: &Path,
    ctx: &ProfileContext,
    found: &FoundVersion,
    args: &Value,
) -> Result<(Value, Vec<Value>), (&'static str, &'static str)> {
    let obj = args
        .as_object()
        .ok_or(("invalid", "The arguments must be an object."))?;
    let base_version = obj
        .get("baseVersion")
        .and_then(safe_i64)
        .filter(|&v| (1..=MAX_VERSION).contains(&v))
        .ok_or(("invalid", "Invalid baseVersion."))?;
    let text = obj
        .get("text")
        .and_then(Value::as_str)
        .ok_or(("invalid", "Invalid text."))?;
    if utf16_len(text) > MAX_WRITE_TEXT_CHARS || has_disallowed_multiline_chars(text) {
        return Err(("invalid", "Invalid text."));
    }
    let Some(type_info) = &found.type_info else {
        return Err(("unsupported", "Artifact is not a typed document."));
    };
    if type_info.format != 1 {
        return Err(("unsupported", "Unsupported artifact format."));
    }
    if found.artifact.head != base_version {
        return Err(("conflict", "Version conflict."));
    }
    let bytes = text.as_bytes();
    if bytes.len() > MAX_INLINE_FILE_BYTES {
        return Err(("too_large", "Content is too large."));
    }
    let existing_paths: HashSet<String> = found.files.iter().map(|f| f.path.clone()).collect();
    let entry_path = match type_info.name.as_str() {
        "document" => {
            check_document_for_write(text, &existing_paths)
                .map_err(|_| ("invalid", "Invalid document content."))?;
            DOCUMENT_ENTRY
        }
        "slides" => {
            let imgs: HashSet<String> = existing_paths
                .into_iter()
                .filter(|p| is_image_path(p))
                .collect();
            parse_deck_validate(text, &imgs).map_err(|_| ("invalid", "Invalid slides content."))?;
            SLIDES_ENTRY
        }
        "sheet" => {
            parse_workbook_validate(text).map_err(|_| ("invalid", "Invalid sheet content."))?;
            SHEET_ENTRY
        }
        "diagram" => {
            parse_diagram_validate(text).map_err(|_| ("invalid", "Invalid diagram content."))?;
            DIAGRAM_ENTRY
        }
        _ => return Err(("unsupported", "Unsupported artifact type.")),
    };
    let mut wconn = db::open_write(profile).map_err(|_| ("failed", "Database unavailable."))?;
    let next_ver = db::write_single_file_version(
        &mut wconn,
        profile,
        &found.artifact.id,
        base_version,
        entry_path,
        bytes,
        Some(1),
        Some(type_info),
        now_ms(),
        ctx.account_id.as_deref(),
    )
    .map_err(|e| match e {
        "conflict" => ("conflict", "Version conflict."),
        "text_too_long" => ("too_large", "Content is too large."),
        _ => ("failed", "Could not save content."),
    })?;
    let events = vec![
        json!({ "event": "changed" }),
        json!({ "event": "version", "id": found.artifact.id, "version": next_ver }),
    ];
    Ok((json!({ "version": next_ver }), events))
}

/// Handles `action: "runtime"` locally without a Node sidecar.
pub(crate) fn handle_runtime(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    projects: &[(String, String)],
    artifact_id: &str,
    message: &Value,
) -> Result<(Value, Vec<Value>), &'static str> {
    let found = db::get_found_version(
        conn,
        artifact_id,
        None,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;

    let obj = message.as_object().ok_or("invalid_request")?;
    let v = obj.get("v").and_then(safe_i64).unwrap_or(RUNTIME_VERSION);
    let req_id = obj.get("id").and_then(Value::as_str).unwrap_or("");
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");

    let none = || ok_answer(v, req_id, Value::Null);
    let refuse = |code: &str, msg: &str| {
        if kind == "use" {
            none()
        } else {
            error_answer(v, req_id, code, msg)
        }
    };

    if v != RUNTIME_VERSION {
        return Ok((
            json!({
                "action": "runtime",
                "artifactId": artifact_id,
                "answer": refuse("unsupported", "This Oinas does not answer this runtime version."),
            }),
            Vec::new(),
        ));
    }
    if kind == "cancel" {
        return Ok((
            json!({
                "action": "runtime",
                "artifactId": artifact_id,
                "answer": none(),
            }),
            Vec::new(),
        ));
    }
    if serde_json::to_vec(message).map_or(usize::MAX, |b| b.len()) > RUNTIME_MESSAGE_BYTES {
        return Ok((
            json!({
                "action": "runtime",
                "artifactId": artifact_id,
                "answer": refuse("too_large", "The message is too large."),
            }),
            Vec::new(),
        ));
    }
    if found.artifact.deleted_at.is_some() {
        return Ok((
            json!({
                "action": "runtime",
                "artifactId": artifact_id,
                "answer": refuse("not_found", "The artifact is not there."),
            }),
            Vec::new(),
        ));
    }

    let cap = obj.get("cap").and_then(Value::as_str).unwrap_or("");
    let (declared, _) = db::declaration_at(conn, artifact_id, found.artifact.head)?;
    let is_content_cap = cap == "content";

    if !is_content_cap && !matches!(cap, "db" | "files" | "sample") {
        return Ok((
            json!({
                "action": "runtime",
                "artifactId": artifact_id,
                "answer": refuse("unsupported", "Oinas has no such capability."),
            }),
            Vec::new(),
        ));
    }
    if !is_content_cap && !declared.iter().any(|c| c == cap) {
        return Ok((
            json!({
                "action": "runtime",
                "artifactId": artifact_id,
                "answer": refuse("not_declared", "The artifact does not declare this capability."),
            }),
            Vec::new(),
        ));
    }

    let mut events = Vec::new();
    let answer = match cap {
        "sample" => {
            // Sampling requires an active agent session; report unavailable cleanly.
            refuse("unsupported", "No agent can answer here.")
        }
        "files" => {
            let project = if !ctx.is_scratch(&found.artifact.project)
                && !found.artifact.project.is_empty()
                && projects.iter().any(|(p, _)| p == &found.artifact.project)
            {
                Some(found.artifact.project.as_str())
            } else {
                None
            };
            let Some(proj) = project else {
                return Ok((
                    json!({
                        "action": "runtime",
                        "artifactId": artifact_id,
                        "answer": refuse("unsupported", "files is not available here."),
                    }),
                    Vec::new(),
                ));
            };
            if !db::has_consent(conn, artifact_id, "files")? {
                if kind == "use" {
                    none()
                } else {
                    error_answer(v, req_id, "not_allowed", "The user has not allowed files.")
                }
            } else if kind == "use" {
                ok_answer(v, req_id, json!({ "ops": FILES_OPS }))
            } else if kind == "stream" {
                error_answer(v, req_id, "unsupported", "files does not stream.")
            } else {
                let op = obj.get("op").and_then(Value::as_str).unwrap_or("");
                if !FILES_OPS.contains(&op) {
                    error_answer(v, req_id, "unsupported", "files has no such operation.")
                } else {
                    let args = obj.get("args").unwrap_or(&Value::Null);
                    match files_call(proj, op, args) {
                        Ok(val) => ok_answer(v, req_id, val),
                        Err((code, msg)) => error_answer(v, req_id, code, msg),
                    }
                }
            }
        }
        "db" => {
            if kind == "use" {
                ok_answer(v, req_id, json!({ "ops": DB_OPS }))
            } else if kind == "stream" {
                error_answer(
                    v,
                    req_id,
                    "unsupported",
                    "db.watch streams are not active locally.",
                )
            } else {
                let op = obj.get("op").and_then(Value::as_str).unwrap_or("");
                if !DB_OPS.contains(&op) {
                    error_answer(v, req_id, "unsupported", "db has no such operation.")
                } else {
                    let args = obj.get("args").unwrap_or(&Value::Null);
                    match db_call(profile, conn, artifact_id, op, args) {
                        Ok(val) => ok_answer(v, req_id, val),
                        Err((code, msg)) => error_answer(v, req_id, code, msg),
                    }
                }
            }
        }
        "content" => {
            if kind == "use" {
                ok_answer(v, req_id, json!({ "ops": CONTENT_OPS }))
            } else if kind == "stream" {
                error_answer(v, req_id, "unsupported", "content does not stream.")
            } else {
                let op = obj.get("op").and_then(Value::as_str).unwrap_or("");
                if op != "write" {
                    error_answer(v, req_id, "unsupported", "content has no such operation.")
                } else {
                    let args = obj.get("args").unwrap_or(&Value::Null);
                    match content_write_call(profile, ctx, &found, args) {
                        Ok((val, mut ev)) => {
                            events.append(&mut ev);
                            ok_answer(v, req_id, val)
                        }
                        Err((code, msg)) => error_answer(v, req_id, code, msg),
                    }
                }
            }
        }
        _ => refuse("unsupported", "Oinas has no such capability."),
    };

    Ok((
        json!({
            "action": "runtime",
            "artifactId": artifact_id,
            "answer": answer,
        }),
        events,
    ))
}

/// Handles `action: "consent"`. Matches `ArtifactConsents.answer()` in
/// `src/agent-host/artifacts/runtime/consent.ts`: an unknown or settled `requestId` fails with
/// `not_found`.
pub(crate) fn handle_consent(
    _request_id: &str,
    _allow: bool,
) -> Result<(Value, Vec<Value>), &'static str> {
    // Synchronous local runtime calls settle without keeping an asynchronous prompt open, so no
    // pending consent question matches any incoming requestId.
    Err("not_found")
}
