//! Pure-Rust bounded OOXML support (`.xlsx`, `.pptx`, `.docx`) for the desktop artifacts service.
//!
//! Provides safe, strictly bounded ZIP and XML handling (`zip` 6 with `deflate-flate2` and
//! `quick-xml` 0.41) for `officeSummary`, `openOfficeFile`, `import`, `export`, and `saveBack`,
//! preserving exact API shapes, loss accounting, conflict guards, and fail-closed `needs_host`
//! delegation before any writes for unsupported features.

mod archive;
mod docx;
mod pptx;
mod xlsx;
mod xml;

#[cfg(test)]
mod tests;

use std::collections::HashMap;

use serde_json::Value;

use super::types::{DOCUMENT_ENTRY, MAX_DISK_FILE_BYTES, NEEDS_HOST, SHEET_ENTRY, SLIDES_ENTRY};
use super::validate::parse_workbook_validate;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfficeError {
    Invalid,
    TooLarge,
    TooMany,
    NeedsHost,
}

impl OfficeError {
    pub(crate) fn into_summary_err(self) -> &'static str {
        match self {
            Self::NeedsHost => NEEDS_HOST,
            Self::Invalid | Self::TooLarge | Self::TooMany => "invalid_request",
        }
    }

    pub(crate) fn into_open_err(self) -> &'static str {
        match self {
            Self::NeedsHost => NEEDS_HOST,
            Self::Invalid | Self::TooLarge | Self::TooMany => "invalid_request",
        }
    }

    pub(crate) fn into_import_err(self) -> &'static str {
        match self {
            Self::NeedsHost => NEEDS_HOST,
            Self::TooLarge => "too_large",
            Self::TooMany => "too_many",
            Self::Invalid => "unreadable",
        }
    }

    pub(crate) fn into_save_back_err(self) -> &'static str {
        match self {
            Self::NeedsHost => NEEDS_HOST,
            Self::Invalid | Self::TooLarge | Self::TooMany => "invalid_request",
        }
    }
}

pub(crate) struct OfficeArtifactData {
    pub(crate) files: Vec<(String, Vec<u8>)>,
    pub(crate) pages: i64,
    pub(crate) type_name: &'static str,
    pub(crate) import_note: Option<String>,
    pub(crate) open_note: String,
    pub(crate) lost: Vec<(String, usize)>,
}

fn clip_codepoints(s: &str, max: usize) -> String {
    s.chars().take(max).collect::<String>().trim().to_owned()
}

fn format_import_note(file: &str, pictures: usize, tables: usize, dropped: usize) -> String {
    let mut parts = vec![format!("Imported from {file}")];
    if pictures == 1 {
        parts.push("1 element as a picture".to_owned());
    } else if pictures > 1 {
        parts.push(format!("{pictures} elements as pictures"));
    }
    if tables == 1 {
        parts.push("1 chart as a table".to_owned());
    } else if tables > 1 {
        parts.push(format!("{tables} charts as tables"));
    }
    if dropped == 1 {
        parts.push("1 element left out".to_owned());
    } else if dropped > 1 {
        parts.push(format!("{dropped} elements left out"));
    }
    clip_codepoints(&parts.join(" \u{00b7} "), 200)
}

fn extension_lower(path: &str) -> String {
    match path.rfind('.') {
        Some(dot) => path[dot + 1..].to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Computes `OfficeSummary` for `.docx`, `.pptx`, or `.xlsx` bytes.
pub(crate) fn office_summary(rel_path: &str, bytes: &[u8]) -> Result<Value, OfficeError> {
    match extension_lower(rel_path).as_str() {
        "docx" => docx::docx_summary(bytes),
        "pptx" => pptx::pptx_summary(bytes),
        "xlsx" => xlsx::xlsx_summary(bytes),
        _ => Err(OfficeError::Invalid),
    }
}

/// Converts `.docx`, `.pptx`, or `.xlsx` bytes into artifact files, type, pages, note, and losses.
pub(crate) fn read_office_artifact(
    base: &str,
    ext: &str,
    bytes: &[u8],
) -> Result<OfficeArtifactData, OfficeError> {
    match ext {
        "docx" => {
            let read = docx::read_docx_document(bytes)?;
            let mut files = Vec::with_capacity(1 + read.images.len());
            files.push((DOCUMENT_ENTRY.to_owned(), read.markdown.into_bytes()));
            files.extend(read.images);
            let note = format_import_note(base, 0, 0, read.dropped_pictures);
            Ok(OfficeArtifactData {
                files,
                pages: 1,
                type_name: "document",
                import_note: Some(note.clone()),
                open_note: note,
                lost: Vec::new(),
            })
        }
        "pptx" => {
            let read = pptx::read_pptx_deck(bytes)?;
            let written = format!(
                "{}\n",
                serde_json::to_string_pretty(&read.deck).map_err(|_| OfficeError::Invalid)?
            );
            let slide_count = read
                .deck
                .get("slides")
                .and_then(Value::as_array)
                .map(Vec::len)
                .unwrap_or(1) as i64;
            let mut files = Vec::with_capacity(1 + read.images.len());
            files.push((SLIDES_ENTRY.to_owned(), written.into_bytes()));
            files.extend(read.images);
            let note = format_import_note(
                base,
                read.report.pictures,
                read.report.tables,
                read.report.dropped,
            );
            Ok(OfficeArtifactData {
                files,
                pages: slide_count.max(1),
                type_name: "slides",
                import_note: Some(note.clone()),
                open_note: note,
                lost: Vec::new(),
            })
        }
        "xlsx" => {
            let read = xlsx::read_xlsx_workbook(bytes)?;
            let written = format!(
                "{}\n",
                serde_json::to_string_pretty(&read.book).map_err(|_| OfficeError::Invalid)?
            );
            if parse_workbook_validate(&written).is_err() {
                return Err(OfficeError::Invalid);
            }
            let data = written.into_bytes();
            if data.len() > MAX_DISK_FILE_BYTES {
                return Err(OfficeError::TooLarge);
            }
            let dropped: usize = read.lost.iter().map(|(_, c)| *c).sum();
            let open_note = format_import_note(base, 0, 0, dropped);
            let import_note = if dropped > 0 {
                Some(open_note.clone())
            } else {
                None
            };
            Ok(OfficeArtifactData {
                files: vec![(SHEET_ENTRY.to_owned(), data)],
                pages: 1,
                type_name: "sheet",
                import_note,
                open_note,
                lost: read.lost,
            })
        }
        _ => Err(OfficeError::Invalid),
    }
}

/// Computes `officeFileLost` for an existing OOXML file on disk (`xlsx` only; `docx`/`pptx` are empty).
pub(crate) fn office_file_lost(
    format: &str,
    bytes: &[u8],
    before: bool,
) -> Result<Vec<(String, usize)>, OfficeError> {
    match format {
        "xlsx" => xlsx::xlsx_file_lost(bytes, before),
        "docx" | "pptx" => Ok(Vec::new()),
        _ => Err(OfficeError::Invalid),
    }
}

/// Exports a `"document"` artifact's Markdown + images to `.docx` bytes.
pub(crate) fn export_docx_bytes(
    title: &str,
    markdown: &str,
    images: &HashMap<String, Vec<u8>>,
    max_bytes: usize,
) -> Result<Vec<u8>, OfficeError> {
    docx::write_docx_document(title, markdown, images, max_bytes)
}

/// Exports a `"slides"` artifact's validated deck + images to `.pptx` bytes.
pub(crate) fn export_pptx_bytes(
    title: &str,
    deck: &Value,
    images: &HashMap<String, Vec<u8>>,
    max_bytes: usize,
) -> Result<Vec<u8>, OfficeError> {
    pptx::write_pptx_deck(title, deck, images, max_bytes)
}

/// Exports a `"sheet"` artifact's validated workbook to `.xlsx` bytes.
pub(crate) fn export_xlsx_bytes(
    title: &str,
    book: &Value,
    max_bytes: usize,
) -> Result<Vec<u8>, OfficeError> {
    xlsx::write_xlsx_workbook(title, book, max_bytes)
}
