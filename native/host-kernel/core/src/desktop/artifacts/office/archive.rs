use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Cursor, Read, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::super::types::MAX_DISK_FILE_BYTES;
use super::xml::{MAX_XML_BYTES, XmlError, XmlNode, parse_xml};

pub(crate) const MAX_ARCHIVE_BYTES: usize = MAX_DISK_FILE_BYTES;
pub(crate) const MAX_ARCHIVE_ENTRIES: usize = 4_096;
pub(crate) const MAX_ENTRY_INFLATED_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const MAX_TOTAL_INFLATED_BYTES: usize = 64 * 1024 * 1024;
const MAX_ARCHIVE_PATH_BYTES: usize = 512;
const INFLATION_RATIO_THRESHOLD_BYTES: usize = 512 * 1024;
const MAX_INFLATION_RATIO: u64 = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveError {
    TooLarge,
    Unsafe,
    Invalid,
    Unsupported,
}

#[derive(Debug, Clone)]
pub(crate) struct RelEntry {
    pub(crate) rel_type: String,
    pub(crate) target: String,
    pub(crate) external: bool,
}

pub(crate) struct OfficeArchive {
    entries: BTreeMap<String, Vec<u8>>,
    lower_index: HashMap<String, String>,
}

fn validate_archive_path(raw: &str, allow_dir: bool) -> Result<(&str, bool), ArchiveError> {
    if raw.is_empty() || raw.len() > MAX_ARCHIVE_PATH_BYTES {
        return Err(ArchiveError::Unsafe);
    }
    if raw.bytes().any(|b| b < 0x20 || b == 0x7f) || raw.contains('\\') || raw.starts_with('/') {
        return Err(ArchiveError::Unsafe);
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(ArchiveError::Unsafe);
    }
    let (trimmed, is_dir) = if let Some(stripped) = raw.strip_suffix('/') {
        if !allow_dir || stripped.is_empty() {
            return Err(ArchiveError::Unsafe);
        }
        (stripped, true)
    } else {
        (raw, false)
    };
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains(':') {
            return Err(ArchiveError::Unsafe);
        }
    }
    Ok((trimmed, is_dir))
}

impl OfficeArchive {
    /// Opens an OOXML ZIP archive in memory with strict bounds on entry count, per-entry and total
    /// inflated bytes, inflation ratio, path safety, symlinks/special files, and duplicate paths.
    pub(crate) fn open(bytes: &[u8]) -> Result<Self, ArchiveError> {
        if bytes.len() > MAX_ARCHIVE_BYTES {
            return Err(ArchiveError::TooLarge);
        }
        let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| ArchiveError::Invalid)?;
        if archive.len() > MAX_ARCHIVE_ENTRIES {
            return Err(ArchiveError::TooLarge);
        }

        let mut entries = BTreeMap::new();
        let mut lower_index = HashMap::new();
        let mut seen_dirs = HashSet::new();
        let mut total_inflated = 0usize;

        for idx in 0..archive.len() {
            let mut file = archive.by_index(idx).map_err(|e| match e {
                zip::result::ZipError::UnsupportedArchive(_) => ArchiveError::Unsupported,
                _ => ArchiveError::Invalid,
            })?;
            if !matches!(
                file.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            ) {
                return Err(ArchiveError::Unsupported);
            }
            if file.is_symlink() {
                return Err(ArchiveError::Unsafe);
            }
            let mut unix_dir = false;
            if let Some(mode) = file.unix_mode() {
                let kind = mode & 0o170_000;
                if kind != 0 && kind != 0o100_000 && kind != 0o040_000 {
                    return Err(ArchiveError::Unsafe);
                }
                unix_dir = kind == 0o040_000;
            }

            let raw_name = file.name().to_owned();
            let (clean, trailing_slash) = validate_archive_path(&raw_name, true)?;
            if unix_dir && !trailing_slash {
                return Err(ArchiveError::Unsafe);
            }
            let is_dir = file.is_dir() || trailing_slash;
            let lower = clean.to_ascii_lowercase();

            if is_dir {
                if file.size() > 0
                    || !seen_dirs.insert(lower.clone())
                    || lower_index.contains_key(&lower)
                {
                    return Err(ArchiveError::Unsafe);
                }
                continue;
            }
            if seen_dirs.contains(&lower) || lower_index.contains_key(&lower) {
                return Err(ArchiveError::Unsafe);
            }

            let remaining = MAX_TOTAL_INFLATED_BYTES.saturating_sub(total_inflated);
            let cap = remaining.min(MAX_ENTRY_INFLATED_BYTES);
            if file.size() > cap as u64 {
                return Err(ArchiveError::TooLarge);
            }
            let compressed = file.compressed_size();
            let mut buf = Vec::with_capacity((file.size() as usize).min(cap));
            let mut limited = Read::by_ref(&mut file).take(cap as u64 + 1);
            limited
                .read_to_end(&mut buf)
                .map_err(|_| ArchiveError::Invalid)?;
            if buf.len() > cap {
                return Err(ArchiveError::TooLarge);
            }
            if buf.len() > INFLATION_RATIO_THRESHOLD_BYTES
                && compressed > 0
                && (buf.len() as u64) > compressed.saturating_mul(MAX_INFLATION_RATIO)
            {
                return Err(ArchiveError::TooLarge);
            }
            total_inflated = total_inflated.saturating_add(buf.len());
            let clean_owned = clean.to_owned();
            lower_index.insert(lower, clean_owned.clone());
            entries.insert(clean_owned, buf);
        }

        Ok(Self {
            entries,
            lower_index,
        })
    }

    pub(crate) fn get(&self, path: &str) -> Option<&[u8]> {
        if let Some(v) = self.entries.get(path) {
            return Some(v.as_slice());
        }
        let actual = self.lower_index.get(&path.to_ascii_lowercase())?;
        self.entries.get(actual).map(Vec::as_slice)
    }

    pub(crate) fn paths(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub(crate) fn read_utf8(&self, path: &str) -> Result<Option<&str>, ArchiveError> {
        let Some(bytes) = self.get(path) else {
            return Ok(None);
        };
        if bytes.len() > MAX_XML_BYTES {
            return Err(ArchiveError::TooLarge);
        }
        let slice = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
        let text = std::str::from_utf8(slice).map_err(|_| ArchiveError::Invalid)?;
        Ok(Some(text))
    }

    pub(crate) fn read_xml(&self, path: &str) -> Result<Option<XmlNode>, ArchiveError> {
        let Some(text) = self.read_utf8(path)? else {
            return Ok(None);
        };
        parse_xml(text).map(Some).map_err(|e| match e {
            XmlError::TooLarge => ArchiveError::TooLarge,
            XmlError::Unsafe => ArchiveError::Unsafe,
            XmlError::Malformed => ArchiveError::Invalid,
        })
    }

    /// Reads OOXML relationships for `part`. External targets are marked `external = true` and
    /// never resolved to archive paths. Internal targets are safely resolved within the archive.
    pub(crate) fn relations(&self, part: &str) -> Result<HashMap<String, RelEntry>, ArchiveError> {
        let mut out = HashMap::new();
        let rels = rels_path(part);
        let Some(root) = self.read_xml(&rels)? else {
            return Ok(out);
        };
        for rel in root.children("Relationship") {
            let Some(id) = rel.attr("Id").filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(raw_target) = rel.attr("Target").filter(|s| !s.is_empty()) else {
                continue;
            };
            let rel_type = rel.attr("Type").unwrap_or("").to_owned();
            let external = rel
                .attr("TargetMode")
                .is_some_and(|m| m.eq_ignore_ascii_case("External"));
            if external {
                out.insert(
                    id.to_owned(),
                    RelEntry {
                        rel_type,
                        target: raw_target.to_owned(),
                        external: true,
                    },
                );
                continue;
            }
            if let Some(resolved) = resolve_part_safe(part, raw_target) {
                out.insert(
                    id.to_owned(),
                    RelEntry {
                        rel_type,
                        target: resolved,
                        external: false,
                    },
                );
            }
        }
        Ok(out)
    }
}

pub(crate) fn rels_path(part: &str) -> String {
    if part.is_empty() {
        return "_rels/.rels".to_owned();
    }
    match part.rfind('/') {
        Some(idx) => format!("{}/_rels/{}.rels", &part[..idx], &part[idx + 1..]),
        None => format!("_rels/{part}.rels"),
    }
}

/// Resolves an internal OOXML relationship target relative to `from`, returning `None` if it
/// attempts traversal outside the archive root, uses backslashes, or carries a URI scheme.
pub(crate) fn resolve_part_safe(from: &str, target: &str) -> Option<String> {
    if target.is_empty()
        || target.len() > MAX_ARCHIVE_PATH_BYTES
        || target.bytes().any(|b| b < 0x20 || b == 0x7f)
        || target.contains('\\')
        || target.contains(':')
    {
        return None;
    }
    let clean_target = target.split('#').next().unwrap_or(target);
    let mut parts: Vec<&str> = if let Some(abs) = clean_target.strip_prefix('/') {
        let _ = abs;
        Vec::new()
    } else {
        match from.rfind('/') {
            Some(idx) => from[..idx].split('/').filter(|s| !s.is_empty()).collect(),
            None => Vec::new(),
        }
    };
    let iter_src = clean_target.strip_prefix('/').unwrap_or(clean_target);
    for seg in iter_src.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop()?;
        } else {
            parts.push(seg);
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    validate_archive_path(&joined, false).ok()?;
    Some(joined)
}

/// Writes a clean, deflated ZIP archive in memory, rejecting duplicate/unsafe paths and bounding
/// total output bytes.
pub(crate) fn write_zip(
    entries: &[(&str, &[u8])],
    max_output_bytes: usize,
) -> Result<Vec<u8>, ArchiveError> {
    if entries.len() > MAX_ARCHIVE_ENTRIES {
        return Err(ArchiveError::TooLarge);
    }
    let mut seen_lower = HashSet::with_capacity(entries.len());
    let mut total_raw = 0usize;
    for &(name, data) in entries {
        let (clean, _) = validate_archive_path(name, false)?;
        if !seen_lower.insert(clean.to_ascii_lowercase()) {
            return Err(ArchiveError::Unsafe);
        }
        total_raw = total_raw.saturating_add(data.len());
        if total_raw > MAX_TOTAL_INFLATED_BYTES {
            return Err(ArchiveError::TooLarge);
        }
    }
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for &(name, data) in entries {
        writer
            .start_file(name, opts)
            .map_err(|_| ArchiveError::Invalid)?;
        writer.write_all(data).map_err(|_| ArchiveError::Invalid)?;
    }
    let cursor = writer.finish().map_err(|_| ArchiveError::Invalid)?;
    let out = cursor.into_inner();
    if out.len() > max_output_bytes {
        return Err(ArchiveError::TooLarge);
    }
    Ok(out)
}
