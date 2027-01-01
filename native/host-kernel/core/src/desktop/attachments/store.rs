//! On-disk attachment store compatible with `src/agent-host/attachments.ts`.
//!
//! Reads and atomically persists `<profile>/state/attachments.json` (version 1) and
//! content-addressed byte blobs under `<profile>/attachments/<sha256><ext>`.
//! Enforces symlink/reparse-point/hardlink safety, 30-day TTL pruning, and
//! reference-counted cleanup of unheld blob files without touching `attachments/sent/`
//! or `attachments/tmp/`.

use super::selection::{
    ATTACHMENT_BYTES, MAX_SAFE_INTEGER, MODEL_IMAGE_TYPES, image_extension_for_mime,
    is_allowed_absolute_root, is_animated_gif, is_plain_extension, is_strictly_inside,
    is_symlink_or_reparse, is_text_type, lowercase_dot_extension, normalize_canonical_path,
    normalize_mime_alias, open_no_follow, same_path, text_extension_for_mime, text_thumb,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};

pub const ATTACHMENT_MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const MAX_STATE_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_SESSIONS_STATE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_DRAFTS_STATE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REF_SCAN_DEPTH: usize = 32;
const RENAME_RETRIES: u32 = 5;
const RENAME_RETRY_BASE: Duration = Duration::from_millis(20);
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct ExternalAttachmentRefs {
    host_owned_ids: HashSet<String>,
    draft_id_counts: HashMap<String, usize>,
    protected_hashes: HashSet<String>,
    uncertain: bool,
}

impl ExternalAttachmentRefs {
    fn is_ttl_protected(&self, id: &str, hash: Option<&str>) -> bool {
        self.host_owned_ids.contains(id)
            || self.draft_id_counts.contains_key(id)
            || hash.is_some_and(|h| self.protected_hashes.contains(h))
    }

    fn is_explicit_remove_protected(&self, id: &str) -> bool {
        self.uncertain
            || self.host_owned_ids.contains(id)
            || self.draft_id_counts.get(id).copied().unwrap_or(0) >= 2
    }

    fn is_unreferenced_release_protected(&self, id: &str) -> bool {
        self.uncertain || self.host_owned_ids.contains(id) || self.draft_id_counts.contains_key(id)
    }

    fn is_blob_protected(&self, file_name: &str) -> bool {
        self.uncertain
            || blob_hash_prefix(file_name).is_some_and(|hash| self.protected_hashes.contains(hash))
    }
}

fn sent_copy_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)attachments(?:[\\/]|%2f|%5c)+sent(?:[\\/]|%2f|%5c)+([0-9a-f]{64})")
            .expect("valid sent copy regex")
    })
}

pub(crate) fn extract_sent_hashes(text: &str, into: &mut HashSet<String>) {
    if !text
        .as_bytes()
        .windows(11)
        .any(|w| w.eq_ignore_ascii_case(b"attachments"))
    {
        return;
    }
    for cap in sent_copy_regex().captures_iter(text) {
        if let Some(m) = cap.get(1) {
            into.insert(m.as_str().to_ascii_lowercase());
        }
    }
}

pub fn extract_user_content_attachment_refs(
    value: &Value,
    ids: &mut HashSet<String>,
    hashes: &mut HashSet<String>,
) {
    scan_user_content_value(value, 0, ids, hashes);
}

fn scan_user_content_value(
    value: &Value,
    depth: usize,
    ids: &mut HashSet<String>,
    hashes: &mut HashSet<String>,
) {
    if depth > MAX_REF_SCAN_DEPTH {
        return;
    }
    match value {
        Value::String(s) => extract_sent_hashes(s, hashes),
        Value::Array(items) => {
            for item in items {
                scan_user_content_value(item, depth + 1, ids, hashes);
            }
        }
        Value::Object(map) => {
            if map.get("kind").and_then(Value::as_str) == Some("attachment")
                && let Some(att) = map.get("attachment").and_then(Value::as_object)
            {
                if let Some(id) = att.get("id").and_then(Value::as_str)
                    && !id.is_empty()
                {
                    ids.insert(id.to_owned());
                }
                for key in ["blob", "hash"] {
                    if let Some(h) = att.get(key).and_then(Value::as_str)
                        && is_valid_sha256_hex_ci(h)
                    {
                        hashes.insert(h.to_ascii_lowercase());
                    }
                }
                for key in ["uri", "path"] {
                    if let Some(s) = att.get(key).and_then(Value::as_str) {
                        extract_sent_hashes(s, hashes);
                    }
                }
            }
            for v in map.values() {
                scan_user_content_value(v, depth + 1, ids, hashes);
            }
        }
        _ => {}
    }
}

fn is_valid_sha256_hex_ci(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn blob_hash_prefix(file_name: &str) -> Option<&str> {
    if file_name.len() < 64 {
        return None;
    }
    let prefix = file_name.get(..64)?;
    if !is_valid_sha256_hex(prefix) {
        return None;
    }
    if file_name.len() > 64 && !file_name.as_bytes()[64..].starts_with(b".") {
        return None;
    }
    Some(prefix)
}

fn collect_external_refs(profile: &Path) -> ExternalAttachmentRefs {
    let mut refs = ExternalAttachmentRefs::default();
    let state_dir = profile.join("state");
    let state_exists = match fs::symlink_metadata(&state_dir) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                refs.uncertain = true;
                return refs;
            }
            true
        }
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(_) => {
            refs.uncertain = true;
            return refs;
        }
    };

    if state_exists {
        // 1. Recovery drafts (`<profile>/state/returned.json`).
        match read_bounded_json_file(&state_dir.join("returned.json"), MAX_STATE_FILE_BYTES) {
            Ok(None) => {}
            Ok(Some(val)) => {
                if val.get("version").and_then(Value::as_u64) == Some(1)
                    && let Some(messages) = val.get("messages").and_then(Value::as_array)
                {
                    for msg in messages {
                        if let Some(content) = msg.get("content") {
                            extract_user_content_attachment_refs(
                                content,
                                &mut refs.host_owned_ids,
                                &mut refs.protected_hashes,
                            );
                        } else {
                            refs.uncertain = true;
                        }
                    }
                } else {
                    refs.uncertain = true;
                }
            }
            Err(()) => refs.uncertain = true,
        }

        // 2. Queued, rewound, interrupted, or pending session drafts (`<profile>/state/sessions.json`).
        match read_bounded_json_file(&state_dir.join("sessions.json"), MAX_SESSIONS_STATE_BYTES) {
            Ok(None) => {}
            Ok(Some(val)) => {
                if val.get("version").and_then(Value::as_u64) == Some(1)
                    && let Some(sessions) = val.get("sessions").and_then(Value::as_array)
                {
                    for sess in sessions {
                        let Some(obj) = sess.as_object() else {
                            refs.uncertain = true;
                            continue;
                        };
                        for field in [
                            "queue",
                            "rewound",
                            "interrupted",
                            "pendingInterSession",
                            "draftedOn",
                        ] {
                            if let Some(v) = obj.get(field)
                                && !v.is_null()
                            {
                                extract_user_content_attachment_refs(
                                    v,
                                    &mut refs.host_owned_ids,
                                    &mut refs.protected_hashes,
                                );
                            }
                        }
                    }
                } else {
                    refs.uncertain = true;
                }
            }
            Err(()) => refs.uncertain = true,
        }
    }

    // 3. Persisted composer drafts (`<profile>/composer-drafts.json`).
    match read_bounded_json_file(
        &profile.join("composer-drafts.json"),
        MAX_DRAFTS_STATE_BYTES,
    ) {
        Ok(None) => {}
        Ok(Some(val)) => {
            if val.get("version").and_then(Value::as_u64) == Some(1)
                && let Some(sessions) = val.get("sessions").and_then(Value::as_object)
            {
                for entry in sessions.values() {
                    let Some(obj) = entry.as_object() else {
                        refs.uncertain = true;
                        continue;
                    };
                    match obj.get("attachments") {
                        None => {}
                        Some(Value::Array(items)) => {
                            let mut seen_in_session = HashSet::new();
                            for item in items {
                                if let Some(id) = item
                                    .as_object()
                                    .and_then(|o| o.get("id"))
                                    .and_then(Value::as_str)
                                    && !id.is_empty()
                                {
                                    if seen_in_session.insert(id) {
                                        *refs.draft_id_counts.entry(id.to_owned()).or_insert(0) +=
                                            1;
                                    }
                                } else {
                                    refs.uncertain = true;
                                }
                            }
                        }
                        Some(_) => refs.uncertain = true,
                    }
                }
            } else {
                refs.uncertain = true;
            }
        }
        Err(()) => refs.uncertain = true,
    }

    refs
}

fn read_bounded_json_file(path: &Path, max_bytes: u64) -> Result<Option<Value>, ()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if is_symlink_or_reparse(&meta) || !meta.is_file() || meta.len() > max_bytes {
        return Err(());
    }
    let mut file = open_no_follow(path, false).map_err(|_| ())?;
    let fd_meta = file.metadata().map_err(|_| ())?;
    if !fd_meta.is_file() || is_symlink_or_reparse(&fd_meta) || fd_meta.len() > max_bytes {
        return Err(());
    }
    let mut buf = Vec::with_capacity(fd_meta.len() as usize);
    (&mut file)
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| ())?;
    if buf.len() as u64 > max_bytes {
        return Err(());
    }
    serde_json::from_slice(&buf).map(Some).map_err(|_| ())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentType {
    Image,
    File,
    Folder,
    Text,
}

impl AttachmentType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::File => "file",
            Self::Folder => "folder",
            Self::Text => "text",
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRecord {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: AttachmentType,
    pub name: String,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
    pub hash: Option<String>,
    pub path: Option<String>,
    pub thumb: Option<String>,
    pub added_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub animated: bool,
}

impl AttachmentRecord {
    pub fn wire_view(&self) -> Value {
        let mut out = json!({
            "id": self.id,
            "type": self.kind.as_str(),
            "name": self.name,
            "mimeType": self.mime_type,
            "size": self.size,
            "thumb": self.thumb,
        });
        if self.animated {
            out["animated"] = json!(true);
        }
        out
    }

    pub fn saved_file_name(&self) -> Option<String> {
        let hash = self.hash.as_deref()?;
        Some(blob_file_name(
            self.kind,
            &self.name,
            hash,
            self.mime_type.as_deref(),
            self.extension.as_deref(),
        ))
    }
}

pub fn blob_file_name(
    kind: AttachmentType,
    name: &str,
    hash: &str,
    mime_type: Option<&str>,
    extension: Option<&str>,
) -> String {
    match kind {
        AttachmentType::File => {
            let ext = lowercase_dot_extension(name);
            if is_plain_extension(&ext) {
                return format!("{hash}{ext}");
            }
            let mime = mime_type.unwrap_or_default();
            let fallback = image_extension_for_mime(mime)
                .or_else(|| text_extension_for_mime(mime))
                .unwrap_or(if is_text_type(Some(mime)) { ".txt" } else { "" });
            format!("{hash}{fallback}")
        }
        AttachmentType::Text => {
            if let Some(ext) = extension {
                return format!("{hash}{ext}");
            }
            let mime = mime_type.unwrap_or_default();
            let ext = image_extension_for_mime(mime).unwrap_or(if is_text_type(Some(mime)) {
                ".txt"
            } else {
                ""
            });
            format!("{hash}{ext}")
        }
        AttachmentType::Image | AttachmentType::Folder => {
            let mime = mime_type.unwrap_or_default();
            let ext = image_extension_for_mime(mime).unwrap_or(if is_text_type(Some(mime)) {
                ".txt"
            } else {
                ""
            });
            format!("{hash}{ext}")
        }
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn is_valid_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn json_safe_u64(value: &Value) -> Option<u64> {
    if let Some(u) = value.as_u64() {
        return (u <= MAX_SAFE_INTEGER).then_some(u);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INTEGER as f64 {
            return Some(f as u64);
        }
    }
    None
}

fn opt_str_or_null(value: Option<&Value>) -> Result<Option<String>, ()> {
    match value {
        Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        _ => Err(()),
    }
}

fn parse_record(value: &Value) -> Option<AttachmentRecord> {
    let obj = value.as_object()?;
    let id = obj.get("id")?.as_str()?.to_owned();
    let kind = match obj.get("type")?.as_str()? {
        "image" => AttachmentType::Image,
        "file" => AttachmentType::File,
        "folder" => AttachmentType::Folder,
        "text" => AttachmentType::Text,
        _ => return None,
    };
    let name = obj.get("name")?.as_str()?.to_owned();
    let mime_type = opt_str_or_null(obj.get("mimeType")).ok()?;
    let size = match obj.get("size")? {
        Value::Null => None,
        v => Some(json_safe_u64(v)?),
    };
    let thumb = opt_str_or_null(obj.get("thumb")).ok()?;
    let added_at = json_safe_u64(obj.get("addedAt")?)?;
    let held_at = match obj.get("heldAt") {
        None => None,
        Some(v) => Some(json_safe_u64(v)?),
    };
    let extension = match obj.get("extension") {
        None => None,
        Some(Value::String(ext)) if kind == AttachmentType::Text && is_plain_extension(ext) => {
            Some(ext.clone())
        }
        _ => return None,
    };
    let animated = match obj.get("animated") {
        None => false,
        Some(Value::Bool(true)) if kind == AttachmentType::Image => true,
        _ => return None,
    };
    let hash = match obj.get("hash") {
        None | Some(Value::Null) => None,
        Some(Value::String(h)) if is_valid_sha256_hex(h) => Some(h.clone()),
        _ => return None,
    };
    let granted = match obj.get("path") {
        None | Some(Value::Null) => None,
        Some(Value::String(p)) => Some(p.clone()),
        _ => return None,
    };

    let saved = hash.is_some() && mime_type.is_some() && size.is_some();
    let valid = match kind {
        AttachmentType::Image => saved,
        AttachmentType::Text => saved && granted.is_none(),
        AttachmentType::File => {
            if granted.is_some() {
                hash.is_none() && size.is_some()
            } else {
                saved
            }
        }
        AttachmentType::Folder => granted.is_some() && hash.is_none() && size.is_none(),
    };
    if !valid {
        return None;
    }

    Some(AttachmentRecord {
        id,
        kind,
        name,
        mime_type,
        size,
        hash,
        path: granted,
        thumb,
        added_at,
        held_at,
        extension,
        animated,
    })
}

pub struct Store {
    profile: PathBuf,
    state_file: PathBuf,
    blobs_dir: PathBuf,
    order: Vec<String>,
    records: HashMap<String, AttachmentRecord>,
}

impl Store {
    pub fn load(profile: &Path, now_ms: u64) -> Result<Self, &'static str> {
        let canonical_profile = validate_profile_dir(profile)?;
        let state_file = canonical_profile.join("state").join("attachments.json");
        let blobs_dir = canonical_profile.join("attachments");

        let mut store = Self {
            profile: canonical_profile,
            state_file,
            blobs_dir,
            order: Vec::new(),
            records: HashMap::new(),
        };

        let raw_bytes = match read_state_file(&store.state_file)? {
            Some(bytes) => bytes,
            None => return Ok(store),
        };
        let parsed: Value = serde_json::from_slice(&raw_bytes).map_err(|_| "request_failed")?;
        let obj = parsed.as_object().ok_or("request_failed")?;
        if obj.get("version").and_then(Value::as_u64) != Some(1) {
            return Err("request_failed");
        }
        let arr = obj
            .get("attachments")
            .and_then(Value::as_array)
            .ok_or("request_failed")?;

        let external = collect_external_refs(&store.profile);
        let cutoff = now_ms.saturating_sub(ATTACHMENT_MAX_AGE_MS);
        let mut parsed_count = 0usize;
        let mut skipped_unparsed = false;
        for raw in arr {
            let Some(record) = parse_record(raw) else {
                skipped_unparsed = true;
                continue;
            };
            parsed_count += 1;
            let age_anchor = record.held_at.unwrap_or(record.added_at);
            if age_anchor >= cutoff
                || external.uncertain
                || external.is_ttl_protected(&record.id, record.hash.as_deref())
            {
                if !store.records.contains_key(&record.id) {
                    store.order.push(record.id.clone());
                }
                store.records.insert(record.id.clone(), record);
            }
        }

        if store.records.len() != parsed_count && !external.uncertain && !skipped_unparsed {
            store.save()?;
            store.prune_unheld_blobs(&external);
        }

        Ok(store)
    }

    pub fn get(&self, id: &str) -> Result<&AttachmentRecord, &'static str> {
        self.records.get(id).ok_or("not_found")
    }

    pub fn blob_path(&self, record: &AttachmentRecord) -> Result<PathBuf, &'static str> {
        let name = record.saved_file_name().ok_or("invalid_request")?;
        if name.contains(['/', '\\']) || name.is_empty() {
            return Err("operation_restricted");
        }
        Ok(self.blobs_dir.join(name))
    }

    pub fn read_bytes(&self, id: &str) -> Result<(&AttachmentRecord, Vec<u8>), &'static str> {
        let record = self.get(id)?;
        let path = self.blob_path(record)?;
        let bytes = read_blob_file(&path)?;
        Ok((record, bytes))
    }

    pub fn add_saved_bytes(
        &mut self,
        name: String,
        raw_mime: &str,
        bytes: &[u8],
        thumb: Option<String>,
        now_ms: u64,
    ) -> Result<AttachmentRecord, &'static str> {
        let mime = normalize_mime_alias(raw_mime);
        if is_text_type(Some(mime)) && (bytes.len() as u64) <= super::selection::EMBED_BYTES {
            if let Some(text) = super::selection::text_of(bytes) {
                return self.add_text_bytes(name, mime, bytes, text, now_ms);
            }
        }
        let is_image = MODEL_IMAGE_TYPES.contains(&mime);
        let animated = is_image && mime == "image/gif" && is_animated_gif(bytes);
        let kind = if is_image {
            AttachmentType::Image
        } else {
            AttachmentType::File
        };
        let hash = sha256_hex(bytes);
        let file_name = blob_file_name(kind, &name, &hash, Some(mime), None);
        self.write_blob_file(&file_name, bytes)?;

        let id = crate::desktop::catalog::random_uuid_v4().map_err(|_| "request_failed")?;
        let record = AttachmentRecord {
            id: id.clone(),
            kind,
            name,
            mime_type: Some(mime.to_owned()),
            size: Some(bytes.len() as u64),
            hash: Some(hash),
            path: None,
            thumb: if is_image { thumb } else { None },
            added_at: now_ms,
            held_at: None,
            extension: None,
            animated,
        };
        self.insert_and_save(record.clone(), Some(&file_name))?;
        Ok(record)
    }

    fn add_text_bytes(
        &mut self,
        name: String,
        mime: &str,
        bytes: &[u8],
        text: &str,
        now_ms: u64,
    ) -> Result<AttachmentRecord, &'static str> {
        let extension = text_extension_for_mime(mime).unwrap_or(".txt");
        let hash = sha256_hex(bytes);
        let file_name = blob_file_name(
            AttachmentType::Text,
            &name,
            &hash,
            Some(mime),
            Some(extension),
        );
        self.write_blob_file(&file_name, bytes)?;

        let id = crate::desktop::catalog::random_uuid_v4().map_err(|_| "request_failed")?;
        let record = AttachmentRecord {
            id: id.clone(),
            kind: AttachmentType::Text,
            name,
            mime_type: Some(mime.to_owned()),
            size: Some(bytes.len() as u64),
            hash: Some(hash),
            path: None,
            thumb: Some(text_thumb(text)),
            added_at: now_ms,
            held_at: None,
            extension: Some(extension.to_owned()),
            animated: false,
        };
        self.insert_and_save(record.clone(), Some(&file_name))?;
        Ok(record)
    }

    pub fn add_disk_folder(
        &mut self,
        name: String,
        disk_path: String,
        now_ms: u64,
    ) -> Result<AttachmentRecord, &'static str> {
        let id = crate::desktop::catalog::random_uuid_v4().map_err(|_| "request_failed")?;
        let record = AttachmentRecord {
            id,
            kind: AttachmentType::Folder,
            name,
            mime_type: None,
            size: None,
            hash: None,
            path: Some(disk_path),
            thumb: None,
            added_at: now_ms,
            held_at: None,
            extension: None,
            animated: false,
        };
        self.insert_and_save(record.clone(), None)?;
        Ok(record)
    }

    pub fn add_disk_file(
        &mut self,
        name: String,
        disk_path: String,
        mime_type: Option<String>,
        size: u64,
        now_ms: u64,
    ) -> Result<AttachmentRecord, &'static str> {
        let id = crate::desktop::catalog::random_uuid_v4().map_err(|_| "request_failed")?;
        let record = AttachmentRecord {
            id,
            kind: AttachmentType::File,
            name,
            mime_type,
            size: Some(size),
            hash: None,
            path: Some(disk_path),
            thumb: None,
            added_at: now_ms,
            held_at: None,
            extension: None,
            animated: false,
        };
        self.insert_and_save(record.clone(), None)?;
        Ok(record)
    }

    pub fn add_disk_image(
        &mut self,
        name: String,
        disk_path: String,
        mime: &str,
        bytes: &[u8],
        thumb: Option<String>,
        animated: bool,
        now_ms: u64,
    ) -> Result<AttachmentRecord, &'static str> {
        let hash = sha256_hex(bytes);
        let file_name = blob_file_name(AttachmentType::Image, &name, &hash, Some(mime), None);
        self.write_blob_file(&file_name, bytes)?;

        let id = crate::desktop::catalog::random_uuid_v4().map_err(|_| "request_failed")?;
        let record = AttachmentRecord {
            id,
            kind: AttachmentType::Image,
            name,
            mime_type: Some(mime.to_owned()),
            size: Some(bytes.len() as u64),
            hash: Some(hash),
            path: Some(disk_path),
            thumb,
            added_at: now_ms,
            held_at: None,
            extension: None,
            animated,
        };
        self.insert_and_save(record.clone(), Some(&file_name))?;
        Ok(record)
    }

    pub fn update(
        &mut self,
        id: &str,
        thumb: Option<String>,
        scaled: Option<(&str, &[u8])>,
    ) -> Result<AttachmentRecord, &'static str> {
        let prev = self.get(id)?.clone();
        if prev.kind != AttachmentType::Image {
            return Err("invalid_request");
        }
        let mut next = prev.clone();
        next.thumb = thumb;

        // Never overwrite preserved animated GIF bytes with a flattened scaled copy.
        let Some((scaled_mime, scaled_bytes)) = scaled.filter(|_| !prev.animated) else {
            self.records.insert(id.to_owned(), next.clone());
            self.save()?;
            return Ok(next);
        };
        if !MODEL_IMAGE_TYPES.contains(&scaled_mime) {
            return Err("invalid_request");
        }
        let new_hash = sha256_hex(scaled_bytes);
        let new_name = blob_file_name(
            AttachmentType::Image,
            &prev.name,
            &new_hash,
            Some(scaled_mime),
            None,
        );
        self.write_blob_file(&new_name, scaled_bytes)?;
        next.mime_type = Some(scaled_mime.to_owned());
        next.size = Some(scaled_bytes.len() as u64);
        next.hash = Some(new_hash);

        let old_blob = prev.saved_file_name();
        let external = collect_external_refs(&self.profile);
        self.records.insert(id.to_owned(), next.clone());
        if let Err(err) = self.save() {
            self.records.insert(id.to_owned(), prev);
            if old_blob.as_deref() != Some(new_name.as_str())
                && !self.is_blob_held(&new_name)
                && !external.is_blob_protected(&new_name)
            {
                self.remove_blob_file(&new_name);
            }
            return Err(err);
        }
        if let Some(old_name) = old_blob
            && old_name != new_name
            && !self.is_blob_held(&old_name)
            && !external.is_blob_protected(&old_name)
        {
            self.remove_blob_file(&old_name);
        }
        Ok(next)
    }

    pub fn held(
        &mut self,
        unique_ids: &[String],
        now_ms: u64,
    ) -> Result<Vec<String>, &'static str> {
        let mut held = Vec::new();
        for id in unique_ids {
            if let Some(record) = self.records.get_mut(id) {
                record.held_at = Some(now_ms);
                held.push(id.clone());
            }
        }
        if !held.is_empty() {
            self.save()?;
        }
        Ok(held)
    }

    pub fn remove(&mut self, id: &str) -> Result<(), &'static str> {
        let _ = self.get(id)?;
        self.release(&[id.to_owned()])
    }

    pub fn release(&mut self, ids: &[String]) -> Result<(), &'static str> {
        let external = collect_external_refs(&self.profile);
        let mut removed_blobs = HashSet::new();
        let mut changed = false;
        for id in ids {
            if external.is_explicit_remove_protected(id) {
                continue;
            }
            if let Some(record) = self.records.remove(id) {
                changed = true;
                if let Some(name) = record.saved_file_name() {
                    removed_blobs.insert(name);
                }
            }
        }
        if !changed {
            return Ok(());
        }
        self.order.retain(|id| self.records.contains_key(id));
        self.save()?;
        for name in removed_blobs {
            if !self.is_blob_held(&name) && !external.is_blob_protected(&name) {
                self.remove_blob_file(&name);
            }
        }
        Ok(())
    }

    /// Releases draft attachment records only when verified unreferenced by
    /// remaining persisted drafts, recovery drafts, and session state.
    pub fn release_unreferenced(&mut self, ids: &[String]) -> Result<(), &'static str> {
        let external = collect_external_refs(&self.profile);
        if external.uncertain {
            return Ok(());
        }
        let mut removed_blobs = HashSet::new();
        let mut changed = false;
        for id in ids {
            if external.is_unreferenced_release_protected(id) {
                continue;
            }
            if let Some(record) = self.records.remove(id) {
                changed = true;
                if let Some(name) = record.saved_file_name() {
                    removed_blobs.insert(name);
                }
            }
        }
        if !changed {
            return Ok(());
        }
        self.order.retain(|id| self.records.contains_key(id));
        self.save()?;
        for name in removed_blobs {
            if !self.is_blob_held(&name) && !external.is_blob_protected(&name) {
                self.remove_blob_file(&name);
            }
        }
        Ok(())
    }

    /// Rolls back freshly staged records within a failed batch without unlinking
    /// any pre-existing or externally referenced content-addressed blob.
    pub(super) fn release_staged_rollback(&mut self, ids: &[String]) -> Result<(), &'static str> {
        let external = collect_external_refs(&self.profile);
        let mut removed_blobs = HashSet::new();
        let mut changed = false;
        for id in ids {
            if let Some(record) = self.records.remove(id) {
                changed = true;
                if let Some(name) = record.saved_file_name() {
                    removed_blobs.insert(name);
                }
            }
        }
        if !changed {
            return Ok(());
        }
        self.order.retain(|id| self.records.contains_key(id));
        self.save()?;
        for name in removed_blobs {
            if !self.is_blob_held(&name) && !external.is_blob_protected(&name) {
                self.remove_blob_file(&name);
            }
        }
        Ok(())
    }

    fn insert_and_save(
        &mut self,
        record: AttachmentRecord,
        new_blob: Option<&str>,
    ) -> Result<(), &'static str> {
        let id = record.id.clone();
        self.order.push(id.clone());
        self.records.insert(id.clone(), record);
        if let Err(err) = self.save() {
            self.records.remove(&id);
            self.order.retain(|existing| existing != &id);
            if let Some(name) = new_blob
                && !self.is_blob_held(name)
            {
                self.remove_blob_file(name);
            }
            return Err(err);
        }
        Ok(())
    }

    fn is_blob_held(&self, name: &str) -> bool {
        self.records
            .values()
            .any(|record| record.saved_file_name().as_deref() == Some(name))
    }

    fn save(&self) -> Result<(), &'static str> {
        let state_dir = self.profile.join("state");
        ensure_private_dir(&state_dir)?;
        assert_safe_target_file_or_missing(&self.state_file)?;

        let list: Vec<&AttachmentRecord> = self
            .order
            .iter()
            .filter_map(|id| self.records.get(id))
            .collect();
        let mut serialized = serde_json::to_string_pretty(&json!({
            "version": 1,
            "attachments": list,
        }))
        .map_err(|_| "request_failed")?;
        serialized.push('\n');
        write_file_atomic(&self.state_file, serialized.as_bytes())
    }

    fn write_blob_file(&self, file_name: &str, bytes: &[u8]) -> Result<(), &'static str> {
        if file_name.is_empty() || file_name.contains(['/', '\\']) {
            return Err("operation_restricted");
        }
        ensure_private_dir(&self.blobs_dir)?;
        let canonical_dir = normalize_canonical_path(
            fs::canonicalize(&self.blobs_dir).map_err(|_| "request_failed")?,
        )?;
        if !same_path(&canonical_dir, &self.blobs_dir)
            || !is_strictly_inside(&canonical_dir, &self.profile)
        {
            return Err("operation_restricted");
        }

        let target = canonical_dir.join(file_name);
        match fs::symlink_metadata(&target) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("operation_restricted");
                }
                if meta.is_file() && meta.len() == bytes.len() as u64 {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::MetadataExt as _;
                        if meta.nlink() == 1 {
                            return Ok(());
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        return Ok(());
                    }
                }
                if !meta.is_file() {
                    return Err("request_failed");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err("request_failed"),
        }

        write_file_atomic(&target, bytes)
    }

    fn remove_blob_file(&self, file_name: &str) {
        if file_name.is_empty()
            || file_name == "."
            || file_name == ".."
            || file_name.contains(['/', '\\', '\0'])
        {
            return;
        }
        let Ok(dir_meta) = fs::symlink_metadata(&self.blobs_dir) else {
            return;
        };
        if is_symlink_or_reparse(&dir_meta) || !dir_meta.is_dir() {
            return;
        }
        let target = self.blobs_dir.join(file_name);
        let Ok(meta) = fs::symlink_metadata(&target) else {
            return;
        };
        if is_symlink_or_reparse(&meta) || !meta.is_file() {
            return;
        }
        let _ = fs::remove_file(&target);
    }

    fn prune_unheld_blobs(&self, external: &ExternalAttachmentRefs) {
        if external.uncertain {
            return;
        }
        let Ok(dir_meta) = fs::symlink_metadata(&self.blobs_dir) else {
            return;
        };
        if is_symlink_or_reparse(&dir_meta) || !dir_meta.is_dir() {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.blobs_dir) else {
            return;
        };
        let kept: HashSet<String> = self
            .records
            .values()
            .filter_map(AttachmentRecord::saved_file_name)
            .collect();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() || ft.is_symlink() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !kept.contains(&name) && !external.is_blob_protected(&name) {
                self.remove_blob_file(&name);
            }
        }
    }
}

fn validate_profile_dir(profile: &Path) -> Result<PathBuf, &'static str> {
    if !is_allowed_absolute_root(profile) {
        return Err("operation_restricted");
    }
    let meta = fs::symlink_metadata(profile).map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return Err("operation_restricted");
    }
    normalize_canonical_path(fs::canonicalize(profile).map_err(|_| "request_failed")?)
}

fn ensure_private_dir(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_dir() {
                return Err("request_failed");
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let builder = fs::DirBuilder::new();
            #[cfg(unix)]
            let builder = {
                use std::os::unix::fs::DirBuilderExt as _;
                let mut builder = builder;
                builder.mode(0o700);
                builder
            };
            match builder.create(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    let meta = fs::symlink_metadata(path).map_err(|_| "request_failed")?;
                    if is_symlink_or_reparse(&meta) {
                        Err("operation_restricted")
                    } else if meta.is_dir() {
                        Ok(())
                    } else {
                        Err("request_failed")
                    }
                }
                Err(_) => Err("request_failed"),
            }
        }
        Err(_) => Err("request_failed"),
    }
}

fn assert_safe_target_file_or_missing(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            if !meta.is_file() {
                return Err("request_failed");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt as _;
                if meta.nlink() != 1 {
                    return Err("operation_restricted");
                }
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err("request_failed"),
    }
}

fn read_state_file(path: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    if !meta.is_file() {
        return Err("request_failed");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.nlink() != 1 {
            return Err("operation_restricted");
        }
    }
    if meta.len() > MAX_STATE_FILE_BYTES {
        return Err("request_failed");
    }
    let mut file = open_no_follow(path, false).map_err(|e| {
        if e == "operation_restricted" {
            e
        } else {
            "request_failed"
        }
    })?;
    let fd_meta = file.metadata().map_err(|_| "request_failed")?;
    if !fd_meta.is_file() || is_symlink_or_reparse(&fd_meta) {
        return Err("operation_restricted");
    }
    if fd_meta.len() > MAX_STATE_FILE_BYTES {
        return Err("request_failed");
    }
    let mut buf = Vec::with_capacity(fd_meta.len() as usize);
    (&mut file)
        .take(MAX_STATE_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() as u64 > MAX_STATE_FILE_BYTES {
        return Err("request_failed");
    }
    Ok(Some(buf))
}

fn read_blob_file(path: &Path) -> Result<Vec<u8>, &'static str> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Err("not_found"),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&meta) {
        return Err("operation_restricted");
    }
    if !meta.is_file() {
        return Err("not_found");
    }
    if meta.len() > ATTACHMENT_BYTES {
        return Err("text_too_long");
    }
    let mut file = open_no_follow(path, false).map_err(|e| {
        if e == "operation_restricted" {
            e
        } else {
            "not_found"
        }
    })?;
    let fd_meta = file.metadata().map_err(|_| "not_found")?;
    if !fd_meta.is_file() || is_symlink_or_reparse(&fd_meta) {
        return Err("operation_restricted");
    }
    if fd_meta.len() > ATTACHMENT_BYTES {
        return Err("text_too_long");
    }
    let mut buf = Vec::with_capacity(fd_meta.len() as usize);
    (&mut file)
        .take(ATTACHMENT_BYTES.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "not_found")?;
    if buf.len() as u64 > ATTACHMENT_BYTES {
        return Err("text_too_long");
    }
    Ok(buf)
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), &'static str> {
    let parent = target.parent().ok_or("request_failed")?;
    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("request_failed")?;
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{base_name}.{}.{seq}.tmp", std::process::id()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }

    let mut file = opts.open(&tmp_path).map_err(|_| "request_failed")?;
    if file.write_all(bytes).is_err() || file.sync_all().is_err() {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err("request_failed");
    }
    drop(file);

    for attempt in 0..=RENAME_RETRIES {
        match fs::rename(&tmp_path, target) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && attempt < RENAME_RETRIES
                    && matches!(
                        err.kind(),
                        ErrorKind::PermissionDenied | ErrorKind::AlreadyExists
                    ) =>
            {
                thread::sleep(RENAME_RETRY_BASE * (attempt + 1));
            }
            Err(_) => {
                let _ = fs::remove_file(&tmp_path);
                return Err("request_failed");
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err("request_failed")
}
