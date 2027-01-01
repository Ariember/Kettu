use std::collections::{HashMap, HashSet};
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::content::has_kettu_diagram_refs;
use super::db;
use super::diagram::export_diagram_svg;
use super::office::{OfficeError, export_docx_bytes, export_pptx_bytes, export_xlsx_bytes};
use super::sheet_csv::export_sheet_csv;
use super::state::{ProfileContext, read_content_bytes};
use super::types::*;
use super::validate::{
    parse_deck_validate, parse_diagram_validate, parse_workbook_validate, write_mermaid_page,
};

const DISALLOWED_BUNDLE_EXTENSIONS: &[&str] = &[
    "app", "bash", "bat", "cmd", "com", "command", "cpl", "dll", "dmg", "exe", "hta", "inf", "jar",
    "jse", "lnk", "msi", "msp", "php", "pif", "pkg", "pl", "ps1", "py", "rb", "reg", "scr", "sh",
    "url", "vbe", "vbs", "wsf", "wsh", "zsh",
];

fn file_extension_lower(file_path: &str) -> Option<String> {
    if file_path.is_empty()
        || has_control_chars(file_path)
        || file_path.contains("..")
        || file_path.contains('\\')
    {
        return None;
    }
    let name = match file_path.rfind('/') {
        Some(idx) => &file_path[idx + 1..],
        None => file_path,
    };
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    Some(name[dot + 1..].to_ascii_lowercase())
}

fn is_export_windows_reserved(segment: &str) -> bool {
    let head = segment.split('.').next().unwrap_or("").to_ascii_uppercase();
    matches!(
        head.as_str(),
        "CON"
            | "AUX"
            | "NUL"
            | "PRN"
            | "CLOCK$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn safe_export_folder_name(raw_title: &str) -> String {
    let mut spaced = String::with_capacity(raw_title.len());
    let mut in_ctrl = false;
    for ch in raw_title.chars() {
        if ch.is_control() {
            if !in_ctrl {
                spaced.push(' ');
                in_ctrl = true;
            }
        } else {
            in_ctrl = false;
            if !matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                spaced.push(ch);
            }
        }
    }
    let trimmed = spaced.trim();
    let sliced = slice_utf16(trimmed, 76);
    let cleaned = sliced.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() || is_export_windows_reserved(cleaned) {
        "Artifact".to_owned()
    } else {
        cleaned.to_owned()
    }
}

pub(crate) fn safe_export_filename(raw_title: &str, format: &str) -> String {
    format!("{}.{format}", safe_export_folder_name(raw_title))
}

fn validate_bundle_entry_path<'a>(
    file_path: &'a str,
    format: &str,
) -> Result<&'a str, &'static str> {
    let bytes = file_path.as_bytes();
    let has_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if file_path.is_empty()
        || utf16_len(file_path) > 512
        || has_control_chars(file_path)
        || file_path.contains('\\')
        || file_path.starts_with('/')
        || has_drive
        || artifact_path_problem(file_path).is_some()
    {
        return Err("request_failed");
    }
    for seg in file_path.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains(':')
            || seg.ends_with('.')
            || seg.ends_with(' ')
            || is_export_windows_reserved(seg)
        {
            return Err("request_failed");
        }
    }
    let ext = file_extension_lower(file_path);
    if let Some(ref e) = ext
        && DISALLOWED_BUNDLE_EXTENSIONS.contains(&e.as_str())
    {
        return Err("request_failed");
    }
    if format == "md" && ext.as_deref() != Some("md") && !is_image_path(file_path) {
        return Err("request_failed");
    }
    Ok(file_path)
}

fn build_bundle_export_result(
    id: &str,
    version: i64,
    format: &str,
    raw_title: &str,
    raw_files: &[(String, Vec<u8>)],
) -> Result<Value, &'static str> {
    if raw_files.is_empty() || raw_files.len() > MAX_EXPORT_BUNDLE_FILES {
        return Err("request_failed");
    }
    let mut seen_lower = HashSet::new();
    let mut total_size = 0usize;
    let mut files = Vec::with_capacity(raw_files.len());
    for (path, bytes) in raw_files {
        let safe_path = validate_bundle_entry_path(path, format)?;
        if !seen_lower.insert(safe_path.to_lowercase()) {
            return Err("request_failed");
        }
        let size = bytes.len();
        if size > MAX_EXPORT_BYTES {
            return Ok(json!({
                "action": "export",
                "status": "too_large",
                "id": id,
                "version": version,
                "format": format,
                "size": size,
                "maxBytes": MAX_EXPORT_BYTES,
            }));
        }
        total_size = total_size.saturating_add(size);
        if total_size > MAX_EXPORT_BUNDLE_BYTES {
            return Ok(json!({
                "action": "export",
                "status": "too_large",
                "id": id,
                "version": version,
                "format": format,
                "size": total_size,
                "maxBytes": MAX_EXPORT_BUNDLE_BYTES,
            }));
        }
        files.push(json!({
            "path": safe_path,
            "size": size,
            "base64": STANDARD.encode(bytes),
        }));
    }
    Ok(json!({
        "action": "export",
        "status": "ready_bundle",
        "id": id,
        "version": version,
        "format": format,
        "suggestedFolder": safe_export_folder_name(raw_title),
        "totalSize": total_size,
        "files": files,
    }))
}

fn format_allowed_for_kind(kind: &str, format: &str) -> bool {
    match kind {
        "diagram" => matches!(format, "svg" | "mmd"),
        "document" => matches!(format, "docx" | "md"),
        "slides" => format == "pptx",
        "sheet" => matches!(format, "xlsx" | "csv"),
        "web" | "canvas" => format == "html",
        _ => false,
    }
}

fn single_export_response(
    id: &str,
    version: i64,
    format: &str,
    title: &str,
    bytes: &[u8],
) -> Value {
    if bytes.len() > MAX_EXPORT_BYTES {
        return json!({
            "action": "export",
            "status": "too_large",
            "id": id,
            "version": version,
            "format": format,
            "size": bytes.len(),
            "maxBytes": MAX_EXPORT_BYTES,
        });
    }
    json!({
        "action": "export",
        "status": "ready",
        "id": id,
        "version": version,
        "format": format,
        "suggestedName": safe_export_filename(title, format),
        "extension": format,
        "size": bytes.len(),
        "base64": STANDARD.encode(bytes),
    })
}

/// Handles `action: "export"` for local persisted artifacts.
///
/// Serves `html`, `md`, `csv`, `mmd`, `svg`, `docx`, `pptx`, and `xlsx` exports natively in Rust.
pub(crate) fn handle_export(
    profile: &Path,
    conn: &Connection,
    ctx: &ProfileContext,
    id: &str,
    version: i64,
    format: &str,
    sheet: Option<i64>,
) -> Result<Value, &'static str> {
    let head_found = db::get_found_version(
        conn,
        id,
        None,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    if head_found.artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let summary_kind = classify_kind(
        head_found.type_info.as_ref().map(|t| t.name.as_str()),
        head_found.version.pages,
        head_found.files.iter().any(|f| f.path == CANVAS_FILE),
    );
    if !format_allowed_for_kind(summary_kind, format) {
        return Err("operation_restricted");
    }

    let found = db::get_found_version(
        conn,
        id,
        Some(version),
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    if found.version.version != version {
        return Err("conflict");
    }
    let title = {
        let t = found.artifact.title.trim();
        if t.is_empty() { "Untitled artifact" } else { t }
    };

    if format == "html" {
        if found.files.is_empty() {
            return Err("request_failed");
        }
        if found.files.len() > MAX_EXPORT_BUNDLE_FILES {
            return Ok(json!({
                "action": "export",
                "status": "too_large",
                "id": id,
                "version": version,
                "format": format,
                "size": found.files.len(),
                "maxBytes": MAX_EXPORT_BUNDLE_FILES,
            }));
        }
        let mut collected: Vec<(String, Vec<u8>)> = Vec::with_capacity(found.files.len());
        let mut total_size = 0usize;
        for file in &found.files {
            let safe_path = validate_bundle_entry_path(&file.path, "html")?;
            if file.size.max(0) as usize > MAX_EXPORT_BYTES {
                return Ok(json!({
                    "action": "export",
                    "status": "too_large",
                    "id": id,
                    "version": version,
                    "format": format,
                    "size": file.size.max(0),
                    "maxBytes": MAX_EXPORT_BYTES,
                }));
            }
            let bytes = match read_content_bytes(profile, &file.hash, MAX_EXPORT_BYTES) {
                Ok(b) => b,
                Err("text_too_long") => {
                    return Ok(json!({
                        "action": "export",
                        "status": "too_large",
                        "id": id,
                        "version": version,
                        "format": format,
                        "size": file.size.max(0),
                        "maxBytes": MAX_EXPORT_BYTES,
                    }));
                }
                Err(e) => return Err(e),
            };
            total_size = total_size.saturating_add(bytes.len());
            if total_size > MAX_EXPORT_BUNDLE_BYTES {
                return Ok(json!({
                    "action": "export",
                    "status": "too_large",
                    "id": id,
                    "version": version,
                    "format": format,
                    "size": total_size,
                    "maxBytes": MAX_EXPORT_BUNDLE_BYTES,
                }));
            }
            collected.push((safe_path.to_owned(), bytes));
        }
        if collected.len() == 1 {
            let ext = file_extension_lower(&collected[0].0);
            if matches!(ext.as_deref(), Some("html" | "htm")) {
                return Ok(single_export_response(
                    id,
                    version,
                    "html",
                    title,
                    &collected[0].1,
                ));
            }
        }
        return build_bundle_export_result(id, version, "html", title, &collected);
    }

    let Some(type_info) = &found.type_info else {
        return Err("conflict");
    };
    if type_info.name != summary_kind {
        return Err("conflict");
    }

    match format {
        "md" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == DOCUMENT_ENTRY)
                .ok_or("request_failed")?;
            if entry.size.max(0) as usize > MAX_EXPORT_BYTES {
                return Ok(json!({
                    "action": "export",
                    "status": "too_large",
                    "id": id,
                    "version": version,
                    "format": "md",
                    "size": entry.size.max(0),
                    "maxBytes": MAX_EXPORT_BYTES,
                }));
            }
            let doc_bytes = match read_content_bytes(profile, &entry.hash, MAX_EXPORT_BYTES) {
                Ok(b) => b,
                Err("text_too_long") => {
                    return Ok(json!({
                        "action": "export",
                        "status": "too_large",
                        "id": id,
                        "version": version,
                        "format": "md",
                        "size": entry.size.max(0),
                        "maxBytes": MAX_EXPORT_BYTES,
                    }));
                }
                Err(e) => return Err(e),
            };
            let doc_text = String::from_utf8_lossy(&doc_bytes);
            if has_kettu_diagram_refs(&doc_text) {
                return Err("operation_restricted");
            }
            let image_files: Vec<&StoredFile> = found
                .files
                .iter()
                .filter(|f| is_image_path(&f.path))
                .collect();
            if image_files.is_empty() {
                return Ok(single_export_response(id, version, "md", title, &doc_bytes));
            }
            let mut bundle = Vec::with_capacity(1 + image_files.len());
            bundle.push((DOCUMENT_ENTRY.to_owned(), doc_bytes));
            for img in image_files {
                if img.size.max(0) as usize > MAX_EXPORT_BYTES {
                    return Ok(json!({
                        "action": "export",
                        "status": "too_large",
                        "id": id,
                        "version": version,
                        "format": "md",
                        "size": img.size.max(0),
                        "maxBytes": MAX_EXPORT_BYTES,
                    }));
                }
                let bytes = match read_content_bytes(profile, &img.hash, MAX_EXPORT_BYTES) {
                    Ok(b) => b,
                    Err("text_too_long") => {
                        return Ok(json!({
                            "action": "export",
                            "status": "too_large",
                            "id": id,
                            "version": version,
                            "format": "md",
                            "size": img.size.max(0),
                            "maxBytes": MAX_EXPORT_BYTES,
                        }));
                    }
                    Err(e) => return Err(e),
                };
                bundle.push((img.path.clone(), bytes));
            }
            build_bundle_export_result(id, version, "md", title, &bundle)
        }
        "csv" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == SHEET_ENTRY)
                .ok_or("request_failed")?;
            if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
                return Err("request_failed");
            }
            let bytes = read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES)
                .map_err(|_| "request_failed")?;
            let text = String::from_utf8_lossy(&bytes);
            let parsed_json: Value = serde_json::from_str(&text).map_err(|_| "request_failed")?;
            let sheets = parsed_json
                .get("sheets")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .ok_or("request_failed")?;
            let sheet_idx = sheet.unwrap_or(0) as usize;
            if sheet_idx >= sheets.len() {
                return Err("invalid_request");
            }
            let book = parse_workbook_validate(&text).map_err(|_| "request_failed")?;
            let csv = export_sheet_csv(&book, sheet_idx)?;
            Ok(single_export_response(
                id,
                version,
                "csv",
                title,
                csv.as_bytes(),
            ))
        }
        "mmd" | "svg" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == DIAGRAM_ENTRY)
                .ok_or("request_failed")?;
            if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
                return Err("request_failed");
            }
            let bytes = read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES)
                .map_err(|_| "request_failed")?;
            let text = String::from_utf8_lossy(&bytes);
            let parsed_json: Value = serde_json::from_str(&text).map_err(|_| "request_failed")?;
            let pages = parsed_json
                .get("pages")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
                .ok_or("request_failed")?;
            let page_idx = sheet.unwrap_or(0) as usize;
            if page_idx >= pages.len() {
                return Err("invalid_request");
            }
            let diagram = parse_diagram_validate(&text).map_err(|_| "request_failed")?;
            if format == "svg" {
                let svg = export_diagram_svg(&diagram, page_idx)?;
                return Ok(single_export_response(
                    id,
                    version,
                    "svg",
                    title,
                    svg.as_bytes(),
                ));
            }
            let mmd = write_mermaid_page(&diagram, page_idx)?;
            Ok(single_export_response(
                id,
                version,
                "mmd",
                title,
                mmd.as_bytes(),
            ))
        }
        "docx" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == DOCUMENT_ENTRY)
                .ok_or("request_failed")?;
            let doc_bytes = read_content_bytes(profile, &entry.hash, MAX_DISK_FILE_BYTES)
                .map_err(|_| "request_failed")?;
            let doc_text = String::from_utf8_lossy(&doc_bytes);
            if has_kettu_diagram_refs(&doc_text) {
                return Err("operation_restricted");
            }
            let mut images = HashMap::new();
            for f in &found.files {
                if is_image_path(&f.path) {
                    let bytes = read_content_bytes(profile, &f.hash, MAX_DISK_FILE_BYTES)
                        .map_err(|_| "request_failed")?;
                    images.insert(f.path.clone(), bytes);
                }
            }
            match export_docx_bytes(title, &doc_text, &images, MAX_EXPORT_BYTES) {
                Ok(bytes) => Ok(single_export_response(id, version, "docx", title, &bytes)),
                Err(OfficeError::TooLarge) => Ok(json!({
                    "action": "export",
                    "status": "too_large",
                    "id": id,
                    "version": version,
                    "format": "docx",
                    "size": MAX_EXPORT_BYTES + 1,
                    "maxBytes": MAX_EXPORT_BYTES,
                })),
                Err(OfficeError::Unsupported) => Err("operation_restricted"),
                Err(OfficeError::Invalid | OfficeError::TooMany) => Err("request_failed"),
            }
        }
        "pptx" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == SLIDES_ENTRY)
                .ok_or("request_failed")?;
            if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
                return Err("request_failed");
            }
            let bytes = read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES)
                .map_err(|_| "request_failed")?;
            let text = String::from_utf8_lossy(&bytes);
            let mut images = HashMap::new();
            let mut image_paths = HashSet::new();
            for f in &found.files {
                if is_image_path(&f.path) {
                    image_paths.insert(f.path.clone());
                    let img_bytes = read_content_bytes(profile, &f.hash, MAX_DISK_FILE_BYTES)
                        .map_err(|_| "request_failed")?;
                    images.insert(f.path.clone(), img_bytes);
                }
            }
            parse_deck_validate(&text, &image_paths).map_err(|_| "request_failed")?;
            let deck: Value = serde_json::from_str(&text).map_err(|_| "request_failed")?;
            match export_pptx_bytes(title, &deck, &images, MAX_EXPORT_BYTES) {
                Ok(out) => Ok(single_export_response(id, version, "pptx", title, &out)),
                Err(OfficeError::TooLarge) => Ok(json!({
                    "action": "export",
                    "status": "too_large",
                    "id": id,
                    "version": version,
                    "format": "pptx",
                    "size": MAX_EXPORT_BYTES + 1,
                    "maxBytes": MAX_EXPORT_BYTES,
                })),
                Err(OfficeError::Unsupported) => Err("operation_restricted"),
                Err(OfficeError::Invalid | OfficeError::TooMany) => Err("request_failed"),
            }
        }
        "xlsx" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == SHEET_ENTRY)
                .ok_or("request_failed")?;
            if entry.size.max(0) as usize > MAX_STRUCTURED_BYTES {
                return Err("request_failed");
            }
            let bytes = read_content_bytes(profile, &entry.hash, MAX_STRUCTURED_BYTES)
                .map_err(|_| "request_failed")?;
            let text = String::from_utf8_lossy(&bytes);
            let book = parse_workbook_validate(&text).map_err(|_| "request_failed")?;
            match export_xlsx_bytes(title, &book, MAX_EXPORT_BYTES) {
                Ok(out) => Ok(single_export_response(id, version, "xlsx", title, &out)),
                Err(OfficeError::TooLarge) => Ok(json!({
                    "action": "export",
                    "status": "too_large",
                    "id": id,
                    "version": version,
                    "format": "xlsx",
                    "size": MAX_EXPORT_BYTES + 1,
                    "maxBytes": MAX_EXPORT_BYTES,
                })),
                Err(OfficeError::Unsupported) => Err("operation_restricted"),
                Err(OfficeError::Invalid | OfficeError::TooMany) => Err("request_failed"),
            }
        }
        _ => Err("operation_restricted"),
    }
}
