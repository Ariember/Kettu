//! Text encoding detection, decoding, and persisted `file-encodings.json` store for
//! `desktop::files`.
//!
//! Mirrors `src/shared/text-encoding.ts`, `src/agent-host/text-encoding/decode.ts`,
//! `src/agent-host/text-encoding/detect.ts`, `src/agent-host/text-encoding/store.ts`,
//! `src/agent-host/text-encoding/remembered.ts`, and `setFileEncoding` / `encodingPlace`
//! in `src/agent-host/host.ts`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use encoding_rs::{
    BIG5, CoderResult, EUC_JP, EUC_KR, Encoding, GB18030, SHIFT_JIS, UTF_8, UTF_16BE, UTF_16LE,
    WINDOWS_1251, WINDOWS_1252,
};
use serde_json::{Map, Value, json};

use super::git_read;
use super::platform::{close_file, is_taken_io, open_exclusive_file, unique_hex_token};
use super::roots;
use super::{
    BINARY_PROBE_BYTES, check_optional_fields, file_read_limit, is_sensitive_file,
    is_symlink_or_reparse, open_verified_regular_file, path_key_for, read_bounded,
    require_safe_path, resolve_confined, strip_windows_prefix, trim_trailing_separators,
    validate_root,
};

const UTF8_BOM: &[u8; 3] = &[0xef, 0xbb, 0xbf];
const MISREAD_MIN: usize = 4;
const MISREAD_SHARE: f64 = 0.2;
const SAMPLE_BYTES: usize = 32 * 1024;
const MARGIN: f64 = 6.0;
const CONTROL_SHARE: f64 = 0.01;

const MAX_STORE_JSON_BYTES: usize = 8 * 1024 * 1024;
const ENCODING_FILES_LIMIT: usize = 500;
const ENCODING_PROJECTS_LIMIT: usize = 200;

fn store_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextEncoding {
    Utf8,
    Gb18030,
    Big5,
    ShiftJis,
    EucJp,
    EucKr,
    Utf16Le,
    Utf16Be,
    Windows1252,
    Windows1251,
}

impl TextEncoding {
    pub(super) fn parse(s: &str) -> Option<Self> {
        match s {
            "utf-8" => Some(Self::Utf8),
            "gb18030" => Some(Self::Gb18030),
            "big5" => Some(Self::Big5),
            "shift_jis" => Some(Self::ShiftJis),
            "euc-jp" => Some(Self::EucJp),
            "euc-kr" => Some(Self::EucKr),
            "utf-16le" => Some(Self::Utf16Le),
            "utf-16be" => Some(Self::Utf16Be),
            "windows-1252" => Some(Self::Windows1252),
            "windows-1251" => Some(Self::Windows1251),
            _ => None,
        }
    }

    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Gb18030 => "gb18030",
            Self::Big5 => "big5",
            Self::ShiftJis => "shift_jis",
            Self::EucJp => "euc-jp",
            Self::EucKr => "euc-kr",
            Self::Utf16Le => "utf-16le",
            Self::Utf16Be => "utf-16be",
            Self::Windows1252 => "windows-1252",
            Self::Windows1251 => "windows-1251",
        }
    }

    fn rs_encoding(self) -> &'static Encoding {
        match self {
            Self::Utf8 => UTF_8,
            Self::Gb18030 => GB18030,
            Self::Big5 => BIG5,
            Self::ShiftJis => SHIFT_JIS,
            Self::EucJp => EUC_JP,
            Self::EucKr => EUC_KR,
            Self::Utf16Le => UTF_16LE,
            Self::Utf16Be => UTF_16BE,
            Self::Windows1252 => WINDOWS_1252,
            Self::Windows1251 => WINDOWS_1251,
        }
    }

    fn is_utf16(self) -> bool {
        matches!(self, Self::Utf16Le | Self::Utf16Be)
    }

    fn is_legacy(self) -> bool {
        !matches!(self, Self::Utf8 | Self::Utf16Le | Self::Utf16Be)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct EncodingChoice {
    pub file: Option<TextEncoding>,
    pub project: Option<TextEncoding>,
    pub insisted: bool,
}

pub(super) const NO_CHOICE: EncodingChoice = EncodingChoice {
    file: None,
    project: None,
    insisted: false,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DecodedText {
    pub text: String,
    pub encoding: TextEncoding,
    pub chosen: Option<TextEncoding>,
    pub exact: bool,
    pub passed_over: Option<TextEncoding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DecodedSides {
    pub before: Option<DecodedText>,
    pub after: Option<DecodedText>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PatchSide {
    Before,
    After,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DecodedPatch {
    pub patch: String,
    pub before: TextEncoding,
    pub after: TextEncoding,
    pub chosen: Option<TextEncoding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EncodingPlace {
    pub project_key: String,
    pub file_key: String,
}

fn has_nul(bytes: &[u8]) -> bool {
    let window = &bytes[..bytes.len().min(BINARY_PROBE_BYTES)];
    memchr::memchr(0, window).is_some()
}

fn has_utf8_bom(bytes: &[u8]) -> bool {
    bytes.starts_with(UTF8_BOM)
}

fn decode_utf16_strict(bytes: &[u8], le: bool) -> Option<String> {
    let payload = if le {
        bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes)
    } else {
        bytes.strip_prefix(&[0xfe, 0xff]).unwrap_or(bytes)
    };
    if (payload.len() & 1) != 0 {
        return None;
    }
    let mut text = String::with_capacity(payload.len());
    let units = payload.chunks_exact(2).map(|pair| {
        let bytes = [pair[0], pair[1]];
        if le {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        }
    });
    for decoded in char::decode_utf16(units) {
        text.push(decoded.ok()?);
    }
    Some(text)
}

fn decode_utf16(
    bytes: &[u8],
    encoding: TextEncoding,
    chosen: Option<TextEncoding>,
) -> Option<DecodedText> {
    let le = match encoding {
        TextEncoding::Utf16Le => true,
        TextEncoding::Utf16Be => false,
        _ => return None,
    };
    let text = decode_utf16_strict(bytes, le)?;
    if text
        .chars()
        .any(|c| c == '\0' || c == '\u{fffe}' || c == '\u{ffff}')
    {
        return None;
    }
    Some(DecodedText {
        text,
        encoding,
        chosen,
        exact: true,
        passed_over: None,
    })
}

fn decode_lossy(bytes: &[u8], encoding: TextEncoding) -> String {
    match encoding {
        TextEncoding::Utf8 => UTF_8.decode_without_bom_handling(bytes).0.into_owned(),
        TextEncoding::Utf16Le => UTF_16LE.decode_with_bom_removal(bytes).0.into_owned(),
        TextEncoding::Utf16Be => UTF_16BE.decode_with_bom_removal(bytes).0.into_owned(),
        other => other
            .rs_encoding()
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

fn decode_as(bytes: &[u8], encoding: TextEncoding, chosen: Option<TextEncoding>) -> DecodedText {
    let strict = match encoding {
        TextEncoding::Utf8 => std::str::from_utf8(bytes).ok().map(str::to_owned),
        TextEncoding::Utf16Le => decode_utf16_strict(bytes, true),
        TextEncoding::Utf16Be => decode_utf16_strict(bytes, false),
        other => other
            .rs_encoding()
            .decode_without_bom_handling_and_without_replacement(bytes)
            .map(|cow| cow.into_owned()),
    };
    match strict {
        Some(text) => DecodedText {
            text,
            encoding,
            chosen,
            exact: true,
            passed_over: None,
        },
        None => DecodedText {
            text: decode_lossy(bytes, encoding),
            encoding,
            chosen,
            exact: false,
            passed_over: None,
        },
    }
}

fn decode_marked(bytes: &[u8]) -> Option<DecodedText> {
    if bytes.starts_with(&[0xff, 0xfe]) {
        return decode_utf16(bytes, TextEncoding::Utf16Le, None);
    }
    if bytes.starts_with(&[0xfe, 0xff]) {
        return decode_utf16(bytes, TextEncoding::Utf16Be, None);
    }
    if !has_utf8_bom(bytes) || has_nul(bytes) {
        return None;
    }
    std::str::from_utf8(bytes).ok().map(|text| DecodedText {
        text: text.to_owned(),
        encoding: TextEncoding::Utf8,
        chosen: None,
        exact: true,
        passed_over: None,
    })
}

fn decode_chosen(bytes: &[u8], file: TextEncoding) -> Option<DecodedText> {
    if file.is_utf16()
        && let Some(text) = decode_utf16(bytes, file, Some(file))
    {
        return Some(text);
    }
    if has_nul(bytes) {
        return None;
    }
    Some(decode_as(bytes, file, Some(file)))
}

fn decode_automatic(
    bytes: &[u8],
    project: Option<TextEncoding>,
    like: Option<TextEncoding>,
) -> Option<DecodedText> {
    if has_nul(bytes) {
        return None;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Some(DecodedText {
            text: text.to_owned(),
            encoding: TextEncoding::Utf8,
            chosen: None,
            exact: true,
            passed_over: None,
        });
    }
    if let Some(proj) = project {
        let read = decode_as(bytes, proj, Some(proj));
        if read.exact {
            return Some(read);
        }
    }
    if let Some(found) = detect_legacy_encoding(bytes) {
        return Some(decode_as(bytes, found, None));
    }
    if let Some(hint) = like {
        let read = decode_as(bytes, hint, None);
        if read.exact {
            return Some(read);
        }
    }
    Some(decode_as(bytes, TextEncoding::Utf8, None))
}

fn is_misread(text: &str) -> bool {
    let mut bad = 0usize;
    let mut good = 0usize;
    for ch in text.chars() {
        let code = ch as u32;
        let is_bad_ctrl = if code < 0x20 {
            !(0x09..=0x0d).contains(&code) && code != 0x1b
        } else {
            (0x7f..0xa0).contains(&code)
        };
        if is_bad_ctrl || code == 0xfffd {
            bad += 1;
        } else if code >= 0xa0 {
            good += 1;
        }
    }
    bad >= MISREAD_MIN && (bad as f64) >= ((bad + good) as f64) * MISREAD_SHARE
}

pub(super) fn decode_text(
    bytes: &[u8],
    choice: EncodingChoice,
    like: Option<TextEncoding>,
) -> Option<DecodedText> {
    if let Some(marked) = decode_marked(bytes) {
        return Some(marked);
    }
    let Some(file) = choice.file else {
        return decode_automatic(bytes, choice.project, like);
    };
    let read = decode_chosen(bytes, file)?;
    if !choice.insisted
        && is_misread(&read.text)
        && let Some(mut automatic) = decode_automatic(bytes, choice.project, like)
        && !is_misread(&automatic.text)
    {
        automatic.passed_over = Some(file);
        return Some(automatic);
    }
    Some(read)
}

fn recognized(side: Option<&DecodedText>) -> Option<TextEncoding> {
    let s = side?;
    if s.encoding.is_legacy() {
        Some(s.encoding)
    } else {
        None
    }
}

fn is_non_ascii_utf8(bytes: &[u8]) -> bool {
    bytes.iter().any(|&b| b >= 0x80) && std::str::from_utf8(bytes).is_ok()
}

pub(super) fn decode_sides(before: &[u8], after: &[u8], choice: EncodingChoice) -> DecodedSides {
    let mut before_choice = choice;
    let mut after_choice = choice;
    if let Some(file) = choice.file
        && file != TextEncoding::Utf8
    {
        let was_utf8 = is_non_ascii_utf8(before);
        let is_utf8 = is_non_ascii_utf8(after);
        let before_legacy = std::str::from_utf8(before).is_err();
        let after_legacy = std::str::from_utf8(after).is_err();
        if was_utf8 && after_legacy {
            before_choice = NO_CHOICE;
        }
        if is_utf8 && before_legacy {
            after_choice = NO_CHOICE;
        }
    }
    let mut old = decode_text(before, before_choice, None);
    let mut now = decode_text(after, after_choice, None);
    if old
        .as_ref()
        .is_some_and(|s| s.encoding == TextEncoding::Utf8 && !s.exact && s.chosen.is_none())
    {
        old = decode_text(before, before_choice, recognized(now.as_ref()));
    } else if now
        .as_ref()
        .is_some_and(|s| s.encoding == TextEncoding::Utf8 && !s.exact && s.chosen.is_none())
    {
        now = decode_text(after, after_choice, recognized(old.as_ref()));
    }
    DecodedSides {
        before: old,
        after: now,
    }
}

pub(super) fn decode_patch<S>(bytes: &[u8], choice: EncodingChoice, mut sample: S) -> DecodedPatch
where
    S: FnMut(PatchSide) -> Option<Vec<u8>>,
{
    if choice.file.is_none()
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return DecodedPatch {
            patch: text.to_owned(),
            before: TextEncoding::Utf8,
            after: TextEncoding::Utf8,
            chosen: None,
        };
    }

    let mut lines: Vec<&[u8]> = Vec::new();
    let mut start = 0usize;
    while start < bytes.len() {
        let end = match memchr::memchr(b'\n', &bytes[start..]) {
            Some(rel) => start + rel + 1,
            None => bytes.len(),
        };
        lines.push(&bytes[start..end]);
        start = end;
    }

    let first_hunk = lines
        .iter()
        .position(|line| line.len() >= 2 && line[0] == b'@' && line[1] == b'@');
    let body = match first_hunk {
        Some(idx) => &lines[idx..],
        None => &[],
    };

    let side_bytes = |marker: u8| -> Vec<u8> {
        let mut out = Vec::new();
        for &line in body {
            if let Some(&first) = line.first()
                && (first == marker || first == b' ')
            {
                out.extend_from_slice(&line[1..]);
            }
        }
        out
    };

    let mut evidence = |side: PatchSide| -> Vec<u8> {
        let marker = match side {
            PatchSide::Before => b'-',
            PatchSide::After => b'+',
        };
        let own = side_bytes(marker);
        if choice.file.is_some() {
            if let Some(head) = sample(side)
                && has_utf8_bom(&head)
            {
                let mut combined = Vec::with_capacity(UTF8_BOM.len() + own.len());
                combined.extend_from_slice(UTF8_BOM);
                combined.extend_from_slice(&own);
                return combined;
            }
            return own;
        }
        if std::str::from_utf8(&own).is_ok() || detect_legacy_encoding(&own).is_some() {
            return own;
        }
        let Some(head) = sample(side) else {
            return own;
        };
        let cut = memchr::memrchr(b'\n', &head).map_or(0, |pos| pos + 1);
        let mut combined = Vec::with_capacity(own.len() + cut);
        combined.extend_from_slice(&own);
        combined.extend_from_slice(&head[..cut]);
        combined
    };

    let before_evidence = evidence(PatchSide::Before);
    let after_evidence = evidence(PatchSide::After);
    let sides = decode_sides(&before_evidence, &after_evidence, choice);
    let old_enc = sides
        .before
        .as_ref()
        .map_or(TextEncoding::Utf8, |s| s.encoding);
    let new_enc = sides
        .after
        .as_ref()
        .map_or(TextEncoding::Utf8, |s| s.encoding);

    let mut patch = String::with_capacity(bytes.len());
    for (idx, &line) in lines.iter().enumerate() {
        let in_header = match first_hunk {
            Some(first) => idx < first,
            None => true,
        };
        if in_header {
            patch.push_str(&decode_lossy(line, TextEncoding::Utf8));
        } else {
            let enc = if matches!(line.first(), Some(b'-' | b'@')) {
                old_enc
            } else {
                new_enc
            };
            patch.push_str(&decode_lossy(line, enc));
        }
    }

    DecodedPatch {
        patch,
        before: old_enc,
        after: new_enc,
        chosen: sides
            .before
            .as_ref()
            .and_then(|s| s.chosen)
            .or_else(|| sides.after.as_ref().and_then(|s| s.chosen)),
    }
}

// ---------------------------------------------------------------------------
// Persisted `profile/state/file-encodings.json` store & `setEncoding` action
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct KeptEncoding {
    encoding: TextEncoding,
    at: u64,
    insisted: bool,
}

#[derive(Debug, Clone)]
struct ProjectEncodings {
    encoding: Option<TextEncoding>,
    at: u64,
    files: BTreeMap<String, KeptEncoding>,
}

#[derive(Debug, Clone, Default)]
struct FileEncodingsStoreData {
    projects: BTreeMap<String, ProjectEncodings>,
}

fn time_of(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

fn prune_files(files: BTreeMap<String, KeptEncoding>) -> BTreeMap<String, KeptEncoding> {
    if files.len() <= ENCODING_FILES_LIMIT {
        return files;
    }
    let mut entries: Vec<(String, KeptEncoding)> = files.into_iter().collect();
    entries.sort_by(|a, b| b.1.at.cmp(&a.1.at));
    entries.truncate(ENCODING_FILES_LIMIT);
    entries.into_iter().collect()
}

fn prune_projects(
    projects: BTreeMap<String, ProjectEncodings>,
) -> BTreeMap<String, ProjectEncodings> {
    if projects.len() <= ENCODING_PROJECTS_LIMIT {
        return projects;
    }
    let mut entries: Vec<(String, ProjectEncodings)> = projects.into_iter().collect();
    entries.sort_by(|a, b| b.1.at.cmp(&a.1.at));
    entries.truncate(ENCODING_PROJECTS_LIMIT);
    entries.into_iter().collect()
}

fn parse_store(raw: &Value) -> Result<FileEncodingsStoreData, &'static str> {
    let obj = raw.as_object().ok_or("request_failed")?;
    match obj.get("version").and_then(Value::as_u64) {
        Some(1) => {}
        Some(v) if v > 1 => return Err("unsupported_version"),
        _ => return Err("request_failed"),
    }
    let projects_obj = obj
        .get("projects")
        .and_then(Value::as_object)
        .ok_or("request_failed")?;
    let mut projects = BTreeMap::new();
    for (folder, kept_val) in projects_obj {
        let Some(kept) = kept_val.as_object() else {
            continue;
        };
        let Some(files_obj) = kept.get("files").and_then(Value::as_object) else {
            continue;
        };
        let mut files = BTreeMap::new();
        for (file, val) in files_obj {
            let Some(rec) = val.as_object() else {
                continue;
            };
            let Some(enc) = rec
                .get("encoding")
                .and_then(Value::as_str)
                .and_then(TextEncoding::parse)
            else {
                continue;
            };
            files.insert(
                file.clone(),
                KeptEncoding {
                    encoding: enc,
                    at: time_of(rec.get("at")),
                    insisted: rec.get("insisted") == Some(&Value::Bool(true)),
                },
            );
        }
        let project_enc = kept
            .get("encoding")
            .and_then(Value::as_str)
            .and_then(TextEncoding::parse);
        projects.insert(
            folder.clone(),
            ProjectEncodings {
                encoding: project_enc,
                at: time_of(kept.get("at")),
                files: prune_files(files),
            },
        );
    }
    Ok(FileEncodingsStoreData {
        projects: prune_projects(projects),
    })
}

fn serialize_store(data: &FileEncodingsStoreData) -> Value {
    let mut projects = Map::new();
    for (folder, kept) in &data.projects {
        let mut files = Map::new();
        for (file, entry) in &kept.files {
            let mut rec = Map::new();
            rec.insert("encoding".to_owned(), json!(entry.encoding.as_str()));
            rec.insert("at".to_owned(), json!(entry.at));
            if entry.insisted {
                rec.insert("insisted".to_owned(), Value::Bool(true));
            }
            files.insert(file.clone(), Value::Object(rec));
        }
        let mut proj = Map::new();
        proj.insert(
            "encoding".to_owned(),
            match kept.encoding {
                Some(enc) => json!(enc.as_str()),
                None => Value::Null,
            },
        );
        proj.insert("at".to_owned(), json!(kept.at));
        proj.insert("files".to_owned(), Value::Object(files));
        projects.insert(folder.clone(), Value::Object(proj));
    }
    json!({
        "version": 1,
        "projects": projects,
    })
}

fn load_store(profile: &Path) -> Result<FileEncodingsStoreData, &'static str> {
    let Some(raw) =
        roots::read_safe_state_json_bounded(profile, "file-encodings.json", MAX_STORE_JSON_BYTES)?
    else {
        return Ok(FileEncodingsStoreData::default());
    };
    parse_store(&raw)
}

/// Loads `file-encodings.json` for an explicit write, quarantining corrupt v1/JSON files to a
/// sibling backup instead of failing permanently. Never touches symlinks or newer-version files.
fn load_or_repair_store_for_write(profile: &Path) -> Result<FileEncodingsStoreData, &'static str> {
    match load_store(profile) {
        Ok(store) => Ok(store),
        Err("operation_restricted") => Err("operation_restricted"),
        Err("unsupported_version") => Err("unsupported_version"),
        Err(_) => {
            let state_dir = profile.join("state");
            let target = state_dir.join("file-encodings.json");
            let meta = fs::symlink_metadata(&target).map_err(|_| "request_failed")?;
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err("operation_restricted");
            }
            let backup = state_dir.join(format!(
                "file-encodings.json.corrupt-{}-{}.json",
                now_unix_ms(),
                unique_hex_token(4)
            ));
            fs::rename(&target, &backup).map_err(|_| "request_failed")?;
            Ok(FileEncodingsStoreData::default())
        }
    }
}

fn write_store_atomic(profile: &Path, data: &FileEncodingsStoreData) -> Result<(), &'static str> {
    let profile_meta = fs::symlink_metadata(profile).map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&profile_meta) || !profile_meta.is_dir() {
        return Err("operation_restricted");
    }
    let state_dir = profile.join("state");
    match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err("operation_restricted");
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            fs::create_dir(&state_dir).map_err(|_| "request_failed")?;
        }
        Err(_) => return Err("request_failed"),
    }

    let target = state_dir.join("file-encodings.json");
    if let Ok(meta) = fs::symlink_metadata(&target)
        && (is_symlink_or_reparse(&meta) || !meta.is_file())
    {
        return Err("operation_restricted");
    }

    let bytes = serde_json::to_vec_pretty(&serialize_store(data)).map_err(|_| "request_failed")?;
    let mut temp_path: Option<PathBuf> = None;
    let mut temp_file = None;
    for _ in 0..8 {
        let candidate = state_dir.join(format!(".file-encodings-{}.tmp", unique_hex_token(8)));
        match open_exclusive_file(&candidate, 0o600) {
            Ok(file) => {
                temp_path = Some(candidate);
                temp_file = Some(file);
                break;
            }
            Err(err) if is_taken_io(&err) => continue,
            Err(_) => return Err("request_failed"),
        }
    }
    let (Some(temp_path), Some(mut file)) = (temp_path, temp_file) else {
        return Err("request_failed");
    };
    let write_res = (|| -> std::io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if write_res.is_err() {
        drop(file);
        let _ = fs::remove_file(&temp_path);
        return Err("request_failed");
    }
    if close_file(file).is_err() {
        let _ = fs::remove_file(&temp_path);
        return Err("request_failed");
    }
    if let Err(err) = fs::rename(&temp_path, &target) {
        let _ = fs::remove_file(&temp_path);
        if cfg!(windows) && super::platform::is_rename_refused(&err) {
            let mut opts = OpenOptions::new();
            opts.write(true).create(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                opts.custom_flags(super::FILE_FLAG_OPEN_REPARSE_POINT);
            }
            let mut existing = opts.open(&target).map_err(|_| "request_failed")?;
            let meta = existing.metadata().map_err(|_| "request_failed")?;
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err("operation_restricted");
            }
            existing.set_len(0).map_err(|_| "request_failed")?;
            existing.write_all(&bytes).map_err(|_| "request_failed")?;
            existing.sync_all().map_err(|_| "request_failed")?;
            return Ok(());
        }
        return Err("request_failed");
    }
    Ok(())
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

fn clean_display_path(path: &Path) -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(strip_windows_prefix(&path.to_string_lossy()))
    } else {
        path.to_path_buf()
    }
}

fn component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    if cfg!(windows) {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

fn relative_posix_path(from: &Path, to: &Path) -> String {
    let from_clean = clean_display_path(from);
    let to_clean = clean_display_path(to);
    let from_comps: Vec<Component<'_>> = from_clean.components().collect();
    let to_comps: Vec<Component<'_>> = to_clean.components().collect();

    let mut common = 0usize;
    while common < from_comps.len()
        && common < to_comps.len()
        && component_eq(&from_comps[common], &to_comps[common])
    {
        common += 1;
    }

    if common == 0 {
        return to_clean.to_string_lossy().replace('\\', "/");
    }

    let mut parts: Vec<String> = Vec::new();
    for comp in &from_comps[common..] {
        if matches!(comp, Component::Normal(_)) {
            parts.push("..".to_owned());
        }
    }
    for comp in &to_comps[common..] {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => parts.push("..".to_owned()),
            _ => {}
        }
    }
    parts.join("/")
}

fn canonical_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    trim_trailing_separators(&path_key_for(&raw, cfg!(windows)), cfg!(windows))
}

/// Computes the exact `(project_key, file_key)` matching `encodingPlace` in `src/agent-host/host.ts`.
pub(super) fn resolve_encoding_place(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    target_root: &Path,
    file_base: &Path,
    rel_path: &str,
) -> Result<EncodingPlace, &'static str> {
    let base_str = base.to_str().unwrap_or("");
    let ws_str = workspace_root.to_str().unwrap_or("");
    let is_worktree =
        !base_str.is_empty() && !ws_str.is_empty() && !roots::same_workspace_root(base_str, ws_str);

    let project_path = if is_worktree {
        base.to_path_buf()
    } else if let Some(prof) = profile {
        roots::primary_project_path_for(prof, target_root)?
            .unwrap_or_else(|| target_root.to_path_buf())
    } else {
        target_root.to_path_buf()
    };

    let rel_anchor = if is_worktree {
        fs::canonicalize(target_root).unwrap_or_else(|_| target_root.to_path_buf())
    } else {
        fs::canonicalize(&project_path).unwrap_or_else(|_| project_path.clone())
    };
    let file_anchor = fs::canonicalize(file_base).unwrap_or_else(|_| file_base.to_path_buf());
    let mut full_file = file_anchor;
    for seg in rel_path.split('/') {
        full_file.push(seg);
    }

    let relative = relative_posix_path(&rel_anchor, &full_file);
    let file_key = if cfg!(windows) {
        relative.to_lowercase()
    } else {
        relative
    };

    Ok(EncodingPlace {
        project_key: canonical_key(&project_path),
        file_key,
    })
}

pub(super) fn load_encoding_choice(
    profile: Option<&Path>,
    place: &EncodingPlace,
) -> Result<EncodingChoice, &'static str> {
    let Some(profile) = profile else {
        return Ok(NO_CHOICE);
    };
    let _guard = store_lock().lock().map_err(|_| "request_failed")?;
    let store = load_store(profile)?;
    if store.projects.is_empty() {
        return Ok(NO_CHOICE);
    }
    let Some(kept) = store.projects.get(&place.project_key) else {
        return Ok(NO_CHOICE);
    };
    let own = kept.files.get(&place.file_key);
    Ok(EncodingChoice {
        file: own.map(|f| f.encoding),
        project: kept.encoding,
        insisted: own.is_some_and(|f| f.insisted),
    })
}

/// Drops the file's kept choice when a BOM determined the encoding, matching `readRemembered`
/// in `src/agent-host/text-encoding/remembered.ts`.
pub(super) fn forget_file_encoding(
    profile: Option<&Path>,
    place: &EncodingPlace,
    encoding: TextEncoding,
) {
    let Some(profile) = profile else {
        return;
    };
    let Ok(_guard) = store_lock().lock() else {
        return;
    };
    let Ok(mut store) = load_store(profile) else {
        return;
    };
    let Some(mut kept) = store.projects.remove(&place.project_key) else {
        return;
    };
    let matches = kept
        .files
        .get(&place.file_key)
        .is_some_and(|entry| entry.encoding == encoding);
    if !matches {
        return;
    }
    kept.files.remove(&place.file_key);
    if kept.encoding.is_some() || !kept.files.is_empty() {
        store.projects.insert(place.project_key.clone(), kept);
    }
    store.projects = prune_projects(store.projects);
    let _ = write_store_atomic(profile, &store);
}

fn compute_is_insisted(root: &Path, rel_path: &str, encoding: Option<TextEncoding>) -> bool {
    let Some(enc) = encoding else {
        return false;
    };
    let Ok(canonical_root) = validate_root(root) else {
        return true;
    };
    let Ok(target) = resolve_confined(&canonical_root, rel_path, false) else {
        return true;
    };
    let Ok((mut file, meta)) = open_verified_regular_file(&target) else {
        return true;
    };
    let limit = file_read_limit(rel_path);
    if meta.len() > limit {
        return true;
    }
    let Ok((bytes, exceeded)) = read_bounded(&mut file, limit) else {
        return true;
    };
    if exceeded {
        return true;
    }
    let choice = EncodingChoice {
        file: Some(enc),
        project: None,
        insisted: false,
    };
    match decode_text(&bytes, choice, None) {
        None => true,
        Some(decoded) => decoded.passed_over.is_some(),
    }
}

pub(super) fn handle_set_encoding(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["path", "encoding"], &["repository", "root"])?;
    let Some(profile) = profile else {
        return Err("operation_restricted");
    };
    let target_root = roots::resolve_target_root(
        Some(profile),
        base,
        workspace_root,
        project,
        body.get("root"),
    )?;
    let rel_path = require_safe_path(body, "path")?;
    if is_sensitive_file(rel_path) {
        return Err("operation_restricted");
    }
    let encoding = match body.get("encoding") {
        Some(Value::Null) => None,
        Some(Value::String(s)) => Some(TextEncoding::parse(s).ok_or("invalid_request")?),
        _ => return Err("invalid_request"),
    };
    let repository = match body.get("repository") {
        None => false,
        Some(Value::Bool(v)) => *v,
        Some(_) => return Err("invalid_request"),
    };

    let canonical_root = validate_root(&target_root)?;
    let top = if repository {
        let Some(repo) = git_read::resolve_git_toplevel(&canonical_root)? else {
            return Err("request_failed");
        };
        repo.canon_repo
    } else {
        canonical_root.path.clone()
    };

    let place = resolve_encoding_place(
        Some(profile),
        base,
        workspace_root,
        &target_root,
        &top,
        rel_path,
    )?;
    let insisted = compute_is_insisted(&top, rel_path, encoding);

    let _guard = store_lock().lock().map_err(|_| "request_failed")?;
    let mut store = load_or_repair_store_for_write(profile)?;
    let at = now_unix_ms();
    let existing = store.projects.remove(&place.project_key);
    let prev_project_enc = existing.as_ref().and_then(|p| p.encoding);
    let mut files = existing.map(|p| p.files).unwrap_or_default();
    let again = encoding.is_some_and(|enc| {
        files
            .get(&place.file_key)
            .is_some_and(|f| f.encoding == enc)
    });
    files.remove(&place.file_key);
    if let Some(enc) = encoding {
        files.insert(
            place.file_key,
            KeptEncoding {
                encoding: enc,
                at,
                insisted: insisted || again,
            },
        );
    }
    let next_project_enc = match encoding {
        None => None,
        Some(enc) if enc.is_legacy() => Some(enc),
        Some(_) => prev_project_enc,
    };
    let files = prune_files(files);
    if next_project_enc.is_some() || !files.is_empty() {
        store.projects.insert(
            place.project_key,
            ProjectEncodings {
                encoding: next_project_enc,
                at,
                files,
            },
        );
    }
    store.projects = prune_projects(store.projects);
    write_store_atomic(profile, &store)?;
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Legacy East Asian encoding detection (port of `src/agent-host/text-encoding/detect.ts`)
// ---------------------------------------------------------------------------

struct Model {
    encoding: TextEncoding,
    likely: HashMap<char, f64>,
    rest: f64,
}

fn decode_streaming(encoding: &'static Encoding, sample: &[u8]) -> String {
    let mut decoder = encoding.new_decoder();
    let cap = decoder
        .max_utf8_buffer_length(sample.len())
        .unwrap_or(sample.len().saturating_mul(3));
    let mut out = String::with_capacity(cap);
    let mut offset = 0usize;
    loop {
        let (result, read, _) = decoder.decode_to_string(&sample[offset..], &mut out, false);
        offset += read;
        match result {
            CoderResult::InputEmpty => break,
            CoderResult::OutputFull => {
                out.reserve(sample.len().saturating_sub(offset).max(256));
            }
        }
    }
    out
}

fn decode_rows(encoding: TextEncoding, from: u8, to: u8, first: u8, last: u8) -> Vec<char> {
    let mut bytes = Vec::new();
    for lead in from..=to {
        for trail in first..=last {
            if trail != 0x7f {
                bytes.push(lead);
                bytes.push(trail);
            }
        }
    }
    let (decoded, _) = encoding.rs_encoding().decode_without_bom_handling(&bytes);
    decoded.chars().filter(|&c| c != '\u{fffd}').collect()
}

fn codepoints(slice: &[u16]) -> Vec<char> {
    slice
        .iter()
        .filter_map(|&cp| char::from_u32(u32::from(cp)))
        .collect()
}

fn char_range(from: u32, to: u32) -> Vec<char> {
    (from..=to).filter_map(char::from_u32).collect()
}

fn build_model(encoding: TextEncoding, tiers: Vec<(Vec<char>, f64)>, rest: f64) -> Model {
    let mut likely = HashMap::new();
    let mut left = 1.0_f64;
    for (chars, share) in tiers {
        let mut fresh = HashSet::new();
        for ch in chars {
            if !likely.contains_key(&ch) {
                fresh.insert(ch);
            }
        }
        if !fresh.is_empty() {
            let weight = (share / (fresh.len() as f64)).ln();
            for ch in fresh {
                likely.insert(ch, weight);
            }
        }
        left -= share;
    }
    Model {
        encoding,
        likely,
        rest: (left.max(0.005) / rest).ln(),
    }
}

fn models() -> &'static [Model] {
    static MODELS: OnceLock<Vec<Model>> = OnceLock::new();
    MODELS.get_or_init(|| {
        let kana = || {
            vec![
                (char_range(0x3041, 0x3093), 0.42),
                (char_range(0x30a1, 0x30fc), 0.2),
            ]
        };
        let mut gb_tier4 = char_range(0xff01, 0xff5e);
        gb_tier4.extend(decode_rows(TextEncoding::Gb18030, 0xd8, 0xf7, 0xa1, 0xfe));

        let mut sjis_tiers = kana();
        sjis_tiers.push((codepoints(PUNCTUATION), 0.08));
        sjis_tiers.push((codepoints(KANJI), 0.2));
        sjis_tiers.push((
            decode_rows(TextEncoding::ShiftJis, 0x88, 0x97, 0x40, 0xfc),
            0.08,
        ));
        sjis_tiers.push((char_range(0xff61, 0xff9f), 0.005));

        let mut euc_jp_tiers = kana();
        euc_jp_tiers.push((codepoints(PUNCTUATION), 0.08));
        euc_jp_tiers.push((codepoints(KANJI), 0.2));
        euc_jp_tiers.push((
            decode_rows(TextEncoding::EucJp, 0xb0, 0xcf, 0xa1, 0xfe),
            0.08,
        ));

        vec![
            build_model(
                TextEncoding::Gb18030,
                vec![
                    (codepoints(SIMPLIFIED), 0.65),
                    (codepoints(PUNCTUATION), 0.1),
                    (
                        decode_rows(TextEncoding::Gb18030, 0xb0, 0xd7, 0xa1, 0xfe),
                        0.22,
                    ),
                    (gb_tier4, 0.02),
                ],
                40_000.0,
            ),
            build_model(
                TextEncoding::Big5,
                vec![
                    (codepoints(TRADITIONAL), 0.65),
                    (codepoints(PUNCTUATION), 0.1),
                    (
                        decode_rows(TextEncoding::Big5, 0xa4, 0xc6, 0x40, 0xfe),
                        0.22,
                    ),
                ],
                10_000.0,
            ),
            build_model(TextEncoding::ShiftJis, sjis_tiers, 6_000.0),
            build_model(TextEncoding::EucJp, euc_jp_tiers, 10_000.0),
            build_model(
                TextEncoding::EucKr,
                vec![
                    (codepoints(HANGUL), 0.72),
                    (codepoints(PUNCTUATION), 0.03),
                    (
                        decode_rows(TextEncoding::EucKr, 0xb0, 0xc8, 0xa1, 0xfe),
                        0.22,
                    ),
                ],
                14_000.0,
            ),
        ]
    })
}

fn score_text(text: &str, model: &Model) -> f64 {
    let invalid = (1e-5_f64).ln();
    let ascii = (1.0_f64 / 60.0_f64).ln();
    let mut total = 0.0_f64;
    for ch in text.chars() {
        if (ch as u32) < 0x80 {
            total += ascii;
        } else if ch == '\u{fffd}' {
            total += invalid;
        } else {
            total += model.likely.get(&ch).copied().unwrap_or(model.rest);
        }
    }
    total
}

fn western_score(sample: &[u8]) -> f64 {
    let ascii = (1.0_f64 / 60.0_f64).ln();
    let high_letter = (0.9_f64 / 64.0_f64).ln();
    let high_other = (0.1_f64 / 64.0_f64).ln();
    let mut total = 0.0_f64;
    for &b in sample {
        total += if b < 0x80 {
            ascii
        } else if b < 0xc0 {
            high_other
        } else {
            high_letter
        };
    }
    total
}

fn sample_of(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() && out.len() < SAMPLE_BYTES {
        if bytes[i] == b'\n' {
            start = i + 1;
        }
        if bytes[i] < 0x80 {
            i += 1;
            continue;
        }
        let end = match memchr::memchr(b'\n', &bytes[i..]) {
            Some(rel) => i + rel + 1,
            None => bytes.len(),
        };
        let from = if i - start > 256 { i } else { start };
        let take_end = end.min(from + (SAMPLE_BYTES - out.len()));
        out.extend_from_slice(&bytes[from..take_end]);
        i = end;
        start = end;
    }
    out
}

fn mostly_utf8(sample: &[u8]) -> bool {
    let mut wide = 0usize;
    let mut damaged = 0usize;
    for ch in decode_streaming(UTF_8, sample).chars() {
        if ch == '\u{fffd}' {
            damaged += 1;
        } else if (ch as u32) >= 0x80 {
            wide += 1;
        }
    }
    wide > damaged * 4
}

fn is_noise(sample: &[u8]) -> bool {
    let mut control = 0usize;
    for &b in sample {
        if b == 0x7f || (b < 0x20 && !(0x09..=0x0d).contains(&b) && b != 0x1b) {
            control += 1;
        }
    }
    (control as f64) > (sample.len() as f64) * CONTROL_SHARE
}

pub(super) fn detect_legacy_encoding(bytes: &[u8]) -> Option<TextEncoding> {
    let sample = sample_of(bytes);
    if sample.is_empty() || is_noise(&sample) || mostly_utf8(&sample) {
        return None;
    }
    let mut best: Option<TextEncoding> = None;
    let mut highest = western_score(&sample);
    let mut next = f64::NEG_INFINITY;
    for model in models() {
        let text = decode_streaming(model.encoding.rs_encoding(), &sample);
        let total = score_text(&text, model);
        if total > highest {
            next = highest;
            highest = total;
            best = Some(model.encoding);
        } else if total > next {
            next = total;
        }
    }
    if highest - next >= MARGIN { best } else { None }
}

const SIMPLIFIED: &[u16] = &[
    0x7684, 0x4e00, 0x662f, 0x4e0d, 0x4e86, 0x5728, 0x4eba, 0x6709, 0x6211, 0x4ed6, 0x8fd9, 0x4e2d,
    0x5927, 0x6765, 0x4e0a, 0x4e2a, 0x56fd, 0x5230, 0x8bf4, 0x4eec, 0x4e3a, 0x5b50, 0x548c, 0x4f60,
    0x5730, 0x51fa, 0x9053, 0x4e5f, 0x65f6, 0x5e74, 0x5f97, 0x5c31, 0x90a3, 0x8981, 0x4e0b, 0x4ee5,
    0x751f, 0x4f1a, 0x81ea, 0x7740, 0x53bb, 0x4e4b, 0x8fc7, 0x5bb6, 0x5b66, 0x5bf9, 0x53ef, 0x5979,
    0x91cc, 0x540e, 0x5c0f, 0x4e48, 0x5fc3, 0x591a, 0x5929, 0x800c, 0x80fd, 0x597d, 0x90fd, 0x7136,
    0x6ca1, 0x65e5, 0x4e8e, 0x8d77, 0x8fd8, 0x53d1, 0x6210, 0x4e8b, 0x53ea, 0x4f5c, 0x5f53, 0x60f3,
    0x770b, 0x6587, 0x65e0, 0x5f00, 0x624b, 0x5341, 0x7528, 0x4e3b, 0x884c, 0x65b9, 0x53c8, 0x5982,
    0x524d, 0x6240, 0x672c, 0x89c1, 0x7ecf, 0x5934, 0x9762, 0x516c, 0x540c, 0x4e09, 0x5df2, 0x8001,
    0x4ece, 0x52a8, 0x4e24, 0x957f, 0x77e5, 0x6c11, 0x6837, 0x73b0, 0x5206, 0x5c06, 0x5916, 0x4f46,
    0x8eab, 0x4e9b, 0x4e0e, 0x9ad8, 0x610f, 0x8fdb, 0x628a, 0x6cd5, 0x6b64, 0x5b9e, 0x56de, 0x4e8c,
    0x7406, 0x7f8e, 0x70b9, 0x6708, 0x660e, 0x5176, 0x79cd, 0x58f0, 0x5168, 0x5de5, 0x5df1, 0x8bdd,
    0x513f, 0x8005, 0x5411, 0x60c5, 0x90e8, 0x6b63, 0x540d, 0x5b9a, 0x5973, 0x95ee, 0x529b, 0x673a,
    0x7ed9, 0x7b49, 0x51e0, 0x5f88, 0x4e1a, 0x6700, 0x95f4, 0x65b0, 0x4ec0, 0x6253, 0x4fbf, 0x4f4d,
    0x56e0, 0x91cd, 0x88ab, 0x8d70, 0x7535, 0x56db, 0x7b2c, 0x95e8, 0x76f8, 0x6b21, 0x4e1c, 0x653f,
    0x6d77, 0x53e3, 0x4f7f, 0x6559, 0x897f, 0x518d, 0x5e73, 0x771f, 0x542c, 0x4e16, 0x6c14, 0x4fe1,
    0x5317, 0x5c11, 0x5173, 0x5e76, 0x5185, 0x52a0, 0x5316, 0x7531, 0x5374, 0x4ee3, 0x519b, 0x4ea7,
    0x5165, 0x5148, 0x5c71, 0x4e94, 0x592a, 0x6c34, 0x4e07, 0x5e02, 0x773c, 0x4f53, 0x522b, 0x5904,
    0x603b, 0x624d, 0x573a, 0x5e08, 0x4e66, 0x6bd4, 0x4f4f, 0x5458, 0x4e5d, 0x7b11, 0x6027, 0x901a,
    0x76ee, 0x534e, 0x62a5, 0x7acb, 0x9a6c, 0x547d, 0x5f20, 0x6d3b, 0x96be, 0x795e, 0x6570, 0x4ef6,
    0x5b89, 0x8868, 0x539f, 0x8f66, 0x767d, 0x5e94, 0x8def, 0x671f, 0x53eb, 0x6b7b, 0x5e38, 0x63d0,
    0x611f, 0x91d1, 0x4f55, 0x66f4, 0x53cd, 0x5408, 0x653e, 0x505a, 0x7cfb, 0x8ba1, 0x6216, 0x53f8,
    0x5229, 0x53d7, 0x5149, 0x738b, 0x679c, 0x4eb2, 0x754c, 0x53ca, 0x4eca, 0x4eac, 0x52a1, 0x5236,
    0x89e3, 0x5404, 0x4efb, 0x81f3, 0x6e05, 0x7269, 0x53f0, 0x8c61, 0x8bb0, 0x8fb9, 0x5171, 0x98ce,
    0x6218, 0x5e72, 0x63a5, 0x5b83, 0x8bb8, 0x516b, 0x7279, 0x89c9, 0x671b, 0x76f4, 0x670d, 0x6bdb,
    0x6797, 0x9898, 0x5efa, 0x5357, 0x5ea6, 0x7edf, 0x8272, 0x5b57, 0x8bf7, 0x4ea4, 0x7231, 0x8ba9,
    0x8ba4, 0x7b97, 0x8bba, 0x767e, 0x5403, 0x4e49, 0x79d1, 0x600e, 0x5143, 0x793e, 0x672f, 0x7ed3,
    0x516d, 0x529f, 0x6307, 0x601d, 0x975e, 0x6d41, 0x6bcf, 0x9752, 0x7ba1, 0x592b, 0x8fde, 0x8fdc,
    0x8d44, 0x961f, 0x8ddf, 0x5e26, 0x82b1, 0x5feb, 0x6761, 0x9662, 0x53d8, 0x8054, 0x8a00, 0x6743,
    0x5f80, 0x5c55, 0x8be5, 0x9886, 0x4f20, 0x8fd1, 0x7559, 0x7ea2, 0x6cbb, 0x51b3, 0x5468, 0x4fdd,
    0x8fbe, 0x529e, 0x8fd0, 0x6b66, 0x534a, 0x5019, 0x4e03, 0x5fc5, 0x57ce, 0x7236, 0x5f3a, 0x6b65,
    0x5b8c, 0x9769, 0x6df1, 0x533a, 0x5373, 0x6c42, 0x54c1, 0x58eb, 0x8f6c, 0x91cf, 0x7a7a, 0x751a,
    0x4f17, 0x6280, 0x8f7b, 0x7a0b, 0x544a, 0x6c5f, 0x8bed, 0x82f1, 0x57fa, 0x6d3e, 0x6ee1, 0x5f0f,
    0x674e, 0x606f, 0x5199, 0x5462, 0x8bc6, 0x6781, 0x4ee4, 0x9ec4, 0x5fb7, 0x6536, 0x8138, 0x94b1,
    0x515a, 0x5012, 0x672a, 0x6301, 0x53d6, 0x8bbe, 0x59cb, 0x7248, 0x53cc, 0x5386, 0x8d8a, 0x53f2,
    0x5546, 0x5343, 0x7247, 0x5bb9, 0x7814, 0x50cf, 0x627e, 0x53cb, 0x5b69, 0x7ad9, 0x5e7f, 0x6539,
    0x8bae, 0x5f62, 0x59d4, 0x65e9, 0x623f, 0x97f3, 0x706b, 0x9645, 0x5219, 0x9996, 0x5355, 0x636e,
    0x5bfc, 0x5f71, 0x5931, 0x62ff, 0x7f51, 0x9999, 0x4f3c, 0x65af, 0x4e13, 0x77f3, 0x82e5, 0x5175,
    0x5f1f, 0x8c01, 0x6821, 0x8bfb, 0x5fd7, 0x98de, 0x89c2, 0x4e89, 0x7a76, 0x5305, 0x7ec4, 0x9020,
    0x843d, 0x89c6, 0x6d4e, 0x559c, 0x79bb, 0x867d, 0x574f, 0x5174, 0x5207, 0x6d88, 0x7b26, 0x7f6e,
    0x83b7, 0x521d, 0x4e32, 0x6790, 0x53c2, 0x8fd4, 0x663e, 0x5217, 0x9519, 0x8bef, 0x6237, 0x952e,
    0x503c, 0x7c7b, 0x914d, 0x8c03, 0x8bd5, 0x65b0, 0x589e, 0x5220, 0x9664, 0x67e5, 0x8be2, 0x8f93,
    0x5b58, 0x50a8, 0x6587, 0x4ef6, 0x6001, 0x7801, 0x6ce8, 0x91ca, 0x51fd, 0x91cf, 0x9ed8, 0x8ba4,
    0x542f, 0x505c, 0x6b62, 0x7ebf, 0x7a0b, 0x9501, 0x6e90, 0x6807, 0x7b7e, 0x5c5e, 0x7f16, 0x8f91,
    0x9875, 0x6309, 0x94ae, 0x56fe, 0x6807, 0x9898, 0x94fe, 0x63a5, 0x767b, 0x5f55, 0x5bc6, 0x7801,
    0x9a8c, 0x8bc1, 0x6743, 0x9650, 0x670d, 0x52a1, 0x5668, 0x5ba2, 0x7aef, 0x53e3, 0x534f, 0x8bae,
    0x5757, 0x8282, 0x70b9, 0x7d22, 0x5f15, 0x7f13, 0x51b2, 0x590d, 0x5236, 0x7c98, 0x8d34, 0x786e,
    0x53d6, 0x6d88, 0x4fdd, 0x5f02, 0x5e38, 0x6548, 0x72b6, 0x63cf, 0x8ff0, 0x8f7d, 0x66f4, 0x63a5,
    0x4e0b, 0x8f7d, 0x538b, 0x7f29, 0x89e3, 0x7801, 0x5e93, 0x521b, 0x9500, 0x6bc1, 0x904d, 0x5386,
    0x5faa, 0x73af, 0x5224, 0x65ad, 0x6761, 0x4ef6, 0x5982, 0x679c, 0x5426, 0x5219, 0x8df3, 0x7ee7,
    0x7eed, 0x6267, 0x884c, 0x5b8c, 0x6210, 0x529f, 0x8d25, 0x68c0, 0x6d4b, 0x5904, 0x5237, 0x7ed8,
    0x7a97, 0x83dc, 0x5355, 0x9009, 0x62e9, 0x9879, 0x6846, 0x6eda, 0x5c4f, 0x5e55, 0x50cf, 0x7d20,
    0x989c,
];

const TRADITIONAL: &[u16] = &[
    0x7684, 0x4e00, 0x662f, 0x4e0d, 0x4e86, 0x5728, 0x4eba, 0x6709, 0x6211, 0x4ed6, 0x9019, 0x4e2d,
    0x5927, 0x4f86, 0x4e0a, 0x500b, 0x570b, 0x5230, 0x8aaa, 0x5011, 0x70ba, 0x5b50, 0x548c, 0x4f60,
    0x5730, 0x51fa, 0x9053, 0x4e5f, 0x6642, 0x5e74, 0x5f97, 0x5c31, 0x90a3, 0x8981, 0x4e0b, 0x4ee5,
    0x751f, 0x6703, 0x81ea, 0x8457, 0x53bb, 0x4e4b, 0x904e, 0x5bb6, 0x5b78, 0x5c0d, 0x53ef, 0x5979,
    0x88e1, 0x5f8c, 0x5c0f, 0x9ebc, 0x5fc3, 0x591a, 0x5929, 0x800c, 0x80fd, 0x597d, 0x90fd, 0x7136,
    0x6c92, 0x65e5, 0x65bc, 0x8d77, 0x9084, 0x767c, 0x6210, 0x4e8b, 0x53ea, 0x4f5c, 0x7576, 0x60f3,
    0x770b, 0x6587, 0x7121, 0x958b, 0x624b, 0x5341, 0x7528, 0x4e3b, 0x884c, 0x65b9, 0x53c8, 0x5982,
    0x524d, 0x6240, 0x672c, 0x898b, 0x7d93, 0x982d, 0x9762, 0x516c, 0x540c, 0x4e09, 0x5df2, 0x8001,
    0x5f9e, 0x52d5, 0x5169, 0x9577, 0x77e5, 0x6c11, 0x6a23, 0x73fe, 0x5206, 0x5c07, 0x5916, 0x4f46,
    0x8eab, 0x4e9b, 0x8207, 0x9ad8, 0x610f, 0x9032, 0x628a, 0x6cd5, 0x6b64, 0x5be6, 0x56de, 0x4e8c,
    0x7406, 0x7f8e, 0x9ede, 0x6708, 0x660e, 0x5176, 0x7a2e, 0x8072, 0x5168, 0x5de5, 0x5df1, 0x8a71,
    0x5152, 0x8005, 0x5411, 0x60c5, 0x90e8, 0x6b63, 0x540d, 0x5b9a, 0x5973, 0x554f, 0x529b, 0x6a5f,
    0x7d66, 0x7b49, 0x5e7e, 0x5f88, 0x696d, 0x6700, 0x9593, 0x65b0, 0x4ec0, 0x6253, 0x4fbf, 0x4f4d,
    0x56e0, 0x91cd, 0x88ab, 0x8d70, 0x96fb, 0x56db, 0x7b2c, 0x9580, 0x76f8, 0x6b21, 0x6771, 0x653f,
    0x6d77, 0x53e3, 0x4f7f, 0x6559, 0x897f, 0x518d, 0x5e73, 0x771f, 0x807d, 0x4e16, 0x6c23, 0x4fe1,
    0x5317, 0x5c11, 0x95dc, 0x4e26, 0x5167, 0x52a0, 0x5316, 0x7531, 0x537b, 0x4ee3, 0x8ecd, 0x7522,
    0x5165, 0x5148, 0x5c71, 0x4e94, 0x592a, 0x6c34, 0x842c, 0x5e02, 0x773c, 0x9ad4, 0x5225, 0x8655,
    0x7e3d, 0x624d, 0x5834, 0x5e2b, 0x66f8, 0x6bd4, 0x4f4f, 0x54e1, 0x4e5d, 0x7b11, 0x6027, 0x901a,
    0x76ee, 0x83ef, 0x5831, 0x7acb, 0x99ac, 0x547d, 0x5f35, 0x6d3b, 0x96e3, 0x795e, 0x6578, 0x4ef6,
    0x5b89, 0x8868, 0x539f, 0x8eca, 0x767d, 0x61c9, 0x8def, 0x671f, 0x53eb, 0x6b7b, 0x5e38, 0x63d0,
    0x611f, 0x91d1, 0x4f55, 0x66f4, 0x53cd, 0x5408, 0x653e, 0x505a, 0x7cfb, 0x8a08, 0x6216, 0x53f8,
    0x5229, 0x53d7, 0x5149, 0x738b, 0x679c, 0x89aa, 0x754c, 0x53ca, 0x4eca, 0x4eac, 0x52d9, 0x5236,
    0x89e3, 0x5404, 0x4efb, 0x81f3, 0x6e05, 0x7269, 0x53f0, 0x8c61, 0x8a18, 0x908a, 0x5171, 0x98a8,
    0x6230, 0x63a5, 0x5b83, 0x8a31, 0x7279, 0x89ba, 0x671b, 0x76f4, 0x670d, 0x984c, 0x5efa, 0x5357,
    0x5ea6, 0x7d71, 0x8272, 0x5b57, 0x8acb, 0x4ea4, 0x611b, 0x8b93, 0x8a8d, 0x7b97, 0x8ad6, 0x767e,
    0x7fa9, 0x79d1, 0x600e, 0x5143, 0x793e, 0x8853, 0x7d50, 0x529f, 0x6307, 0x601d, 0x975e, 0x6d41,
    0x6bcf, 0x9752, 0x7ba1, 0x9023, 0x9060, 0x8cc7, 0x968a, 0x5e36, 0x82b1, 0x5feb, 0x689d, 0x9662,
    0x8b8a, 0x806f, 0x8a00, 0x6b0a, 0x5f80, 0x5c55, 0x8a72, 0x9818, 0x50b3, 0x8fd1, 0x7559, 0x6cbb,
    0x6c7a, 0x4fdd, 0x9054, 0x8fa6, 0x904b, 0x6b66, 0x534a, 0x5019, 0x5fc5, 0x57ce, 0x5f37, 0x6b65,
    0x5b8c, 0x6df1, 0x5340, 0x5373, 0x6c42, 0x54c1, 0x8f49, 0x91cf, 0x7a7a, 0x6280, 0x7a0b, 0x544a,
    0x8a9e, 0x82f1, 0x57fa, 0x6eff, 0x5f0f, 0x606f, 0x5beb, 0x8b58, 0x6975, 0x4ee4, 0x6536, 0x9322,
    0x672a, 0x6301, 0x53d6, 0x8a2d, 0x59cb, 0x7248, 0x96d9, 0x6b77, 0x5546, 0x7247, 0x5bb9, 0x7814,
    0x50cf, 0x627e, 0x7ad9, 0x5ee3, 0x6539, 0x8b70, 0x5f62, 0x59d4, 0x65e9, 0x623f, 0x97f3, 0x5247,
    0x9996, 0x55ae, 0x64da, 0x5c0e, 0x5f71, 0x5931, 0x7db2, 0x4f3c, 0x5c08, 0x82e5, 0x8ab0, 0x6821,
    0x8b80, 0x89c0, 0x5305, 0x7d44, 0x9020, 0x843d, 0x8996, 0x96e2, 0x6d88, 0x7b26, 0x7f6e, 0x7372,
    0x521d, 0x4e32, 0x6790, 0x53c3, 0x8fd4, 0x986f, 0x5217, 0x932f, 0x8aa4, 0x6236, 0x9375, 0x503c,
    0x985e, 0x914d, 0x8abf, 0x8a66, 0x589e, 0x522a, 0x9664, 0x67e5, 0x8a62, 0x8f38, 0x5b58, 0x5132,
    0x6a94, 0x6848, 0x614b, 0x78bc, 0x8a3b, 0x91cb, 0x51fd, 0x9ed8, 0x555f, 0x505c, 0x6b62, 0x7dda,
    0x7a0b, 0x9396, 0x6e90, 0x6a19, 0x7c64, 0x5c6c, 0x7de8, 0x8f2f, 0x9801, 0x6309, 0x9215, 0x5716,
    0x984c, 0x93c8, 0x9023, 0x7d50, 0x767b, 0x9304, 0x5165, 0x5bc6, 0x78bc, 0x9a57, 0x8b49, 0x6b0a,
    0x9650, 0x670d, 0x52d9, 0x5668, 0x5ba2, 0x6236, 0x7aef, 0x57e0, 0x5354, 0x8b70, 0x584a, 0x7bc0,
    0x9ede, 0x7d22, 0x5f15, 0x7de9, 0x885d, 0x8907, 0x88fd, 0x8cbc, 0x78ba, 0x6b61, 0x8fce, 0x7cfb,
    0x7d71, 0x5e33, 0x865f, 0x4f7f, 0x7528, 0x8005, 0x6599, 0x5eab, 0x5efa, 0x7acb, 0x92b7, 0x6bc0,
    0x8ff4, 0x5708, 0x5224, 0x65b7, 0x689d, 0x4ef6, 0x5426, 0x5247, 0x8df3, 0x7e7c, 0x7e8c, 0x57f7,
    0x884c, 0x5b8c, 0x6210, 0x529f, 0x6557, 0x6aa2, 0x6e2c, 0x8655, 0x7406, 0x8996, 0x7a97, 0x9078,
    0x55ae, 0x64c7, 0x9805, 0x76ee, 0x6846, 0x6372, 0x87a2, 0x5e55, 0x984f, 0x8272, 0x806f, 0x7d61,
    0x8a0a, 0x606f, 0x8cc7, 0x8a0a, 0x8edf, 0x9ad4, 0x7a0b, 0x5f0f,
];

const KANJI: &[u16] = &[
    0x65e5, 0x4e00, 0x56fd, 0x4f1a, 0x4eba, 0x5e74, 0x5927, 0x5341, 0x4e8c, 0x672c, 0x4e2d, 0x9577,
    0x51fa, 0x4e09, 0x540c, 0x6642, 0x653f, 0x4e8b, 0x81ea, 0x884c, 0x793e, 0x898b, 0x6708, 0x5206,
    0x8b70, 0x5f8c, 0x524d, 0x6c11, 0x751f, 0x9023, 0x4e94, 0x767a, 0x9593, 0x5bfe, 0x4e0a, 0x90e8,
    0x6771, 0x8005, 0x515a, 0x5730, 0x5408, 0x5e02, 0x696d, 0x5185, 0x76f8, 0x65b9, 0x56db, 0x5b9a,
    0x4eca, 0x56de, 0x65b0, 0x5834, 0x91d1, 0x54e1, 0x4e5d, 0x5165, 0x9078, 0x7acb, 0x958b, 0x624b,
    0x7c73, 0x529b, 0x5b66, 0x554f, 0x9ad8, 0x4ee3, 0x660e, 0x5b9f, 0x5186, 0x95a2, 0x6c7a, 0x5b50,
    0x52d5, 0x4eac, 0x5168, 0x76ee, 0x8868, 0x6226, 0x7d4c, 0x901a, 0x5916, 0x6700, 0x8a00, 0x6c0f,
    0x73fe, 0x7406, 0x8abf, 0x4f53, 0x5316, 0x7530, 0x5f53, 0x516b, 0x516d, 0x7d04, 0x4e3b, 0x984c,
    0x4e0b, 0x9996, 0x610f, 0x6cd5, 0x4e0d, 0x6765, 0x4f5c, 0x6027, 0x7684, 0x8981, 0x7528, 0x5236,
    0x6cbb, 0x5ea6, 0x52d9, 0x5f37, 0x6c17, 0x5c0f, 0x4e03, 0x6210, 0x671f, 0x516c, 0x91ce, 0x5354,
    0x53d6, 0x90fd, 0x548c, 0x7d71, 0x4ee5, 0x6a5f, 0x5e73, 0x7dcf, 0x52a0, 0x5c71, 0x601d, 0x5bb6,
    0x8a71, 0x4e16, 0x53d7, 0x533a, 0x9818, 0x591a, 0x770c, 0x7d9a, 0x9032, 0x6b63, 0x5b89, 0x8a2d,
    0x4fdd, 0x6539, 0x6570, 0x8a18, 0x9662, 0x5973, 0x521d, 0x5317, 0x5348, 0x6307, 0x6a29, 0x5fc3,
    0x754c, 0x652f, 0x7b2c, 0x7523, 0x7d50, 0x767e, 0x6d3e, 0x70b9, 0x6559, 0x5831, 0x6e08, 0x66f8,
    0x5e9c, 0x6d3b, 0x539f, 0x5148, 0x5171, 0x5f97, 0x89e3, 0x540d, 0x4ea4, 0x8cc7, 0x4e88, 0x5ddd,
    0x5411, 0x969b, 0x67fb, 0x52dd, 0x9762, 0x59d4, 0x544a, 0x8ecd, 0x6587, 0x53cd, 0x5143, 0x91cd,
    0x8fd1, 0x5343, 0x8003, 0x5224, 0x8a8d, 0x753b, 0x6d77, 0x53c2, 0x58f2, 0x5229, 0x7d44, 0x77e5,
    0x6848, 0x9053, 0x4fe1, 0x7b56, 0x96c6, 0x5728, 0x4ef6, 0x56e3, 0x5225, 0x7269, 0x5074, 0x4efb,
    0x5f15, 0x4f7f, 0x6c42, 0x6240, 0x6b21, 0x6c34, 0x534a, 0x54c1, 0x6628, 0x8ad6, 0x8a08, 0x6b7b,
    0x5b98, 0x5897, 0x4fc2, 0x611f, 0x7279, 0x60c5, 0x6295, 0x793a, 0x5909, 0x6253, 0x7537, 0x57fa,
    0x79c1, 0x5404, 0x59cb, 0x5cf6, 0x76f4, 0x4e21, 0x671d, 0x9769, 0x4fa1, 0x5f0f, 0x78ba, 0x6751,
    0x63d0, 0x904b, 0x7d42, 0x8aad, 0x8fbc, 0x8868, 0x793a, 0x51e6, 0x7406, 0x8a2d, 0x5b9a, 0x5909,
    0x66f4, 0x8ffd, 0x52a0, 0x524a, 0x9664, 0x691c, 0x7d22, 0x4fdd, 0x5b58, 0x5b9f, 0x884c, 0x7d50,
    0x679c, 0x5024, 0x914d, 0x5217, 0x95a2, 0x6570, 0x5f15, 0x6570, 0x623b, 0x6587, 0x5b57, 0x5217,
    0x753b, 0x9762, 0x63a5, 0x7d9a, 0x5931, 0x6557, 0x6210, 0x529f, 0x958b, 0x59cb, 0x7d42, 0x4e86,
    0x51e6, 0x521d, 0x671f, 0x5316, 0x53d6, 0x5f97, 0x5165, 0x529b, 0x51fa, 0x529b, 0x6709, 0x52b9,
    0x7121, 0x52b9, 0x5fc5, 0x8981, 0x5834, 0x5408, 0x5bfe, 0x8c61, 0x540d, 0x524d, 0x756a, 0x53f7,
    0x7a2e, 0x985e, 0x72b6, 0x614b, 0x30a8, 0x30e9, 0x4e00, 0x89a7, 0x66f4, 0x65b0, 0x767b, 0x9332,
    0x78ba, 0x8a8d, 0x4f7f, 0x7528, 0x53ef, 0x80fd, 0x4f5c, 0x6210, 0x751f, 0x6210, 0x53c2, 0x7167,
];

const HANGUL: &[u16] = &[
    0xc774, 0xb2e4, 0xc758, 0xb294, 0xc5d0, 0xc744, 0xb97c, 0xac00, 0xc740, 0xd55c, 0xd558, 0xace0,
    0xb85c, 0xc9c0, 0xb3c4, 0xc11c, 0xc790, 0xc0ac, 0xae30, 0xc778, 0xc2dc, 0xb300, 0xc5b4, 0xb098,
    0xc815, 0xb9ac, 0xc218, 0xd574, 0xadf8, 0xc544, 0xc77c, 0xc804, 0xc81c, 0xb4e4, 0xbd80, 0xacfc,
    0xc788, 0xbcf4, 0xc2a4, 0xc7a5, 0xc0c1, 0xc8fc, 0xad6c, 0xc870, 0xb77c, 0xc73c, 0xba74, 0xc6d0,
    0xacf5, 0xc548, 0xc131, 0xc120, 0xc5ec, 0xbb34, 0xbe44, 0xad00, 0xb9cc, 0xc5f0, 0xacbd, 0xc18c,
    0xc6a9, 0xc720, 0xc911, 0xbc1c, 0xc138, 0xb3d9, 0xad6d, 0xbc29, 0xc704, 0xacc4, 0xc0dd, 0xc0b0,
    0xd559, 0xbb38, 0xac8c, 0xc2e0, 0xc694, 0xc624, 0xc6b0, 0xbb3c, 0xd654, 0xb418, 0xb2c8, 0xbaa8,
    0xc801, 0xd130, 0xb0b4, 0xd589, 0xac70, 0xc57c, 0xbbf8, 0xc2e4, 0xd1b5, 0xb2f9, 0xc5c6, 0xc601,
    0xd68c, 0xc5c5, 0xac1c, 0xb2e8, 0xb9c8, 0xd2b8, 0xbc14, 0xd604, 0xc640, 0xac04, 0xc591, 0xae08,
    0xbd88, 0xacb0, 0xbc18, 0xac01, 0xb144, 0xc7ac, 0xd22c, 0xae08, 0xc9c4, 0xc791, 0xba85, 0xc2dd,
    0xc800, 0xc678, 0xccb4, 0xb9d0, 0xcd9c, 0xc785, 0xb825, 0xb370, 0xd30c, 0xc77d, 0xc124, 0xc600,
    0xc2b5, 0xb958, 0xc624, 0xce58, 0xd569, 0xac12, 0xd45c, 0xc2dc, 0xd568, 0xd658, 0xbcc0, 0xc218,
    0xac1d, 0xd638, 0xcd9c, 0xc624, 0xb958, 0xc800, 0xc7a5, 0xc0ad, 0xc81c, 0xcd94, 0xc74c, 0xc54a,
    0xac19, 0xac83, 0xd560, 0xb54c, 0xae4c, 0xc6b4, 0xb7ec, 0xb974, 0xb4dc, 0xb41c, 0xb420, 0xbbc0,
    0xd3ec, 0xc911, 0xbd84, 0xac15, 0xbc95, 0xbabb, 0xb610, 0xb9ce, 0xb0a8, 0xbd81, 0xb4f1, 0xad50,
    0xc721, 0xae40, 0xbc15, 0xcd5c, 0xbbfc, 0xad70, 0xc2ec, 0xad8c, 0xc6d4, 0xd615, 0xbc30, 0xc9c1,
    0xc9d1, 0xcd08, 0xae09, 0xbc88, 0xd68c, 0xc57d, 0xac10, 0xc18d, 0xb2ec, 0xc9c1, 0xc811, 0xadfc,
    0xac80, 0xc0c9, 0xb85d, 0xc0c8, 0xd65c, 0xc131, 0xcc38, 0xc2e4, 0xd589, 0xd654, 0xba74, 0xcf54,
    0xb4dc, 0xd14c, 0xd06c, 0xc138, 0xc158, 0xc904, 0xc5f4, 0xd589, 0xd14c, 0xc774, 0xbe14, 0xbc84,
    0xd2bc, 0xd074, 0xb9ad, 0xba54, 0xb274, 0xd56d, 0xbaa9, 0xcc98, 0xc0ac, 0xc6a9, 0xc790, 0xc815,
    0xbcf4, 0xbd88, 0xb7ec, 0xc62c, 0xbc14, 0xb978,
];

const PUNCTUATION: &[u16] = &[
    0x3001, 0x3002, 0x300c, 0x300d, 0x300e, 0x300f, 0x3010, 0x3011, 0x300a, 0x300b, 0x3008, 0x3009,
    0xff08, 0xff09, 0x3014, 0x3015, 0xff1a, 0xff1b, 0xff0c, 0xff0e, 0xff01, 0xff1f, 0x201c, 0x201d,
    0x2018, 0x2019, 0x2026, 0x2014, 0xff0d, 0xff5e, 0x00b7, 0x30fb, 0x3000, 0xff05, 0xff0b, 0xff1d,
    0xff0f, 0xff0a, 0xff03,
];
