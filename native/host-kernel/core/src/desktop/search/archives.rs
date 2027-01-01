//! Ephemeral, unguessable read-only archive search grants and transcript projection,
//! matching `ArchivedLibrary.searchGlobal` and `ArchivedLibrary.read` in
//! `native/desktop/preview/live-admin-archives.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use rusqlite::params;
use serde_json::{Map, Value, json};

use super::fold::{fold_bulk, is_js_whitespace, slice_utf16, trim_js};
use super::redact::{
    archive_project_label, clean_archive_label, clean_archive_metadata, parse_entry_id,
    process_home_dir, redact_log_text_with_home,
};
use super::state::{
    ERR_CONFLICT, ERR_FAILED, ERR_RESTRICTED, MAX_SAFE_INT, ProfileCatalog, SearchCandidate,
    SearchSnippet, SessionMeta, check_cancelled, harness_of, inspect_threads_schema,
    is_fake_agent_id, is_valid_agent_id, is_valid_archive_wire_harness, json_safe_nonneg_u64,
    open_threads_db, read_column, read_thread_header, validate_profile_root,
};

const TITLE_PAGE_SIZE: usize = 50;
const MAX_ARCHIVE_MESSAGE_HITS: usize = 100;
const MAX_EXPORT_ITEMS: usize = MAX_ARCHIVE_MESSAGE_HITS + TITLE_PAGE_SIZE;
const MAX_EXPORT_BYTES: usize = 1024 * 1024;
const MAX_EXPORT_PROJECT_BYTES: usize = 4096;
const MAX_EXPORT_KEY: u64 = 0xffff_ffff_ffff;
const SEARCH_GRANT_TTL_MS: u64 = 5 * 60_000;
const SNAPSHOT_WINDOW_ROWS: i64 = 200;
const MAX_TRANSCRIPT_PAGE_MESSAGES: usize = 60;
const MAX_TRANSCRIPT_PAGE_BYTES: usize = 192 * 1024;
const MAX_ENTRY_TEXT_UNITS: usize = 8_000;
const KEY_RANGE_MIN: u32 = 0x1000_0000;
const KEY_RANGE_SPAN: u32 = 0x7000_0000;

/// Verified read-only grant minted for an archived search hit.
///
/// The client only ever receives the opaque integer `key` and `revision`; it never learns
/// the underlying archived `session_id`, cannot forge keys, and cannot use a search grant
/// for destructive or mutating archive actions (`restore`, `delete`, `review`).
#[derive(Debug, Clone)]
pub struct ArchiveGrant {
    session_id: String,
    signature: String,
    ancestor_signature: Option<String>,
    agent_id: String,
    project_path: String,
}

impl ArchiveGrant {
    /// Returns the verified archived session ID bound to this server-issued grant.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns the session's agent ID at grant mint time.
    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }

    /// Returns the session's project path at grant mint time.
    pub fn project_path(&self) -> &str {
        &self.project_path
    }
}

#[derive(Debug, Clone)]
struct TranscriptMessage {
    pos: i64,
    kind: &'static str,
    text: String,
}

#[derive(Debug)]
struct ArchiveTranscript {
    key: usize,
    older: Option<i64>,
    rows: Vec<TranscriptMessage>,
}

#[derive(Debug, Default)]
pub(super) struct ArchiveSearchState {
    next_key: usize,
    revision: u64,
    search_rows: HashMap<usize, ArchiveGrant>,
    search_expires_ms: u64,
    transcript: Option<ArchiveTranscript>,
}

impl ArchiveSearchState {
    pub(super) fn invalidate(&mut self) {
        self.search_rows.clear();
        self.transcript = None;
        self.search_expires_ms = 0;
    }

    pub(super) fn has_active_grants(&self) -> bool {
        !self.search_rows.is_empty() || self.transcript.is_some()
    }

    /// Returns whether `data` targets an active search-issued archive grant or revision,
    /// matching `ArchivedLibrary::owns_request` for broker-level routing between Cmd+K archive
    /// search grants and the Settings archived manager.
    pub(super) fn owns_request(&self, data: &Value) -> bool {
        if !self.has_active_grants() {
            return false;
        }
        let Some(obj) = data.as_object() else {
            return false;
        };
        if obj.get("action").and_then(Value::as_str) != Some("archives") {
            return false;
        }
        match obj.get("request").and_then(Value::as_str) {
            Some("read") => {
                let matches_rev = self.revision > 0
                    && obj.get("revision").and_then(json_safe_nonneg_u64) == Some(self.revision);
                let matches_key = obj
                    .get("key")
                    .and_then(json_safe_nonneg_u64)
                    .and_then(|k| usize::try_from(k).ok())
                    .is_some_and(|k| {
                        self.search_rows.contains_key(&k)
                            || self.transcript.as_ref().is_some_and(|t| t.key == k)
                    });
                matches_rev || matches_key
            }
            Some("cancel") => {
                self.revision > 0
                    && obj.get("revision").and_then(json_safe_nonneg_u64) == Some(self.revision)
            }
            Some("restore" | "review" | "delete") => {
                let references_search_key =
                    obj.get("keys")
                        .and_then(Value::as_array)
                        .is_some_and(|keys| {
                            keys.iter()
                                .filter_map(json_safe_nonneg_u64)
                                .filter_map(|k| usize::try_from(k).ok())
                                .any(|k| self.search_rows.contains_key(&k))
                        });
                let matches_rev = self.revision > 0
                    && obj.get("revision").and_then(json_safe_nonneg_u64) == Some(self.revision);
                references_search_key || matches_rev
            }
            _ => false,
        }
    }

    /// Exports bounded read-only archive search grants and optional pagination cursor for a
    /// Rust -> Node handoff (`Resume.searchArchives`).
    ///
    /// Never includes raw messages, snippets, titles, or credentials. When the search TTL has
    /// already elapsed at `now_ms`, only an already-open transcript that still has older pages
    /// is exported (with `ttlMs: 0`); otherwise returns `None`.
    pub(super) fn export(&self, now_ms: u64) -> Option<Value> {
        if self.revision == 0 || self.revision > MAX_SAFE_INT || self.search_rows.is_empty() {
            return None;
        }

        let open_history = self.transcript.as_ref().and_then(|t| {
            let older = export_transcript_older(t)?;
            let key_u64 = u64::try_from(t.key).ok()?;
            if key_u64 == 0 || key_u64 > MAX_EXPORT_KEY {
                return None;
            }
            Some((t.key, key_u64, older))
        });

        let ttl_ms = self
            .search_expires_ms
            .saturating_sub(now_ms)
            .min(SEARCH_GRANT_TTL_MS);

        let mut items: Vec<Value> = Vec::new();
        let mut history_exported = false;

        if ttl_ms == 0 {
            let (hist_key, hist_key_u64, older) = open_history?;
            let grant = self.search_rows.get(&hist_key)?;
            let item = encode_export_grant(hist_key_u64, grant)?;
            items.push(item);
            let payload = json!({
                "revision": self.revision,
                "ttlMs": 0,
                "items": items,
                "history": {
                    "key": hist_key_u64,
                    "older": older,
                },
            });
            return serde_json::to_vec(&payload)
                .ok()
                .filter(|bytes| bytes.len() <= MAX_EXPORT_BYTES)
                .map(|_| payload);
        }

        let mut keys: Vec<usize> = self.search_rows.keys().copied().collect();
        keys.sort_unstable();
        for key in keys {
            if items.len() >= MAX_EXPORT_ITEMS {
                break;
            }
            let Ok(key_u64) = u64::try_from(key) else {
                continue;
            };
            if key_u64 == 0 || key_u64 > MAX_EXPORT_KEY {
                continue;
            }
            let Some(grant) = self.search_rows.get(&key) else {
                continue;
            };
            let Some(encoded) = encode_export_grant(key_u64, grant) else {
                continue;
            };
            if open_history.is_some_and(|(hk, _, _)| hk == key) {
                history_exported = true;
            }
            items.push(encoded);
        }

        if items.is_empty() {
            return None;
        }

        let mut payload = Map::with_capacity(4);
        payload.insert("revision".to_owned(), json!(self.revision));
        payload.insert("ttlMs".to_owned(), json!(ttl_ms));
        payload.insert("items".to_owned(), Value::Array(items));
        if history_exported && let Some((_, hist_key_u64, older)) = open_history {
            payload.insert(
                "history".to_owned(),
                json!({
                    "key": hist_key_u64,
                    "older": older,
                }),
            );
        }
        let value = Value::Object(payload);
        serde_json::to_vec(&value)
            .ok()
            .filter(|bytes| bytes.len() <= MAX_EXPORT_BYTES)
            .map(|_| value)
    }

    fn mint_key(&mut self) -> Result<usize, &'static str> {
        if self.next_key == 0 {
            let mut bytes = [0u8; 4];
            getrandom::fill(&mut bytes).map_err(|_| ERR_FAILED)?;
            let rand = u32::from_le_bytes(bytes);
            self.next_key = (KEY_RANGE_MIN + (rand % KEY_RANGE_SPAN)) as usize;
        }
        self.next_key = self.next_key.checked_add(1).ok_or(ERR_FAILED)?;
        if u64::try_from(self.next_key).is_ok_and(|k| k > MAX_EXPORT_KEY) {
            return Err(ERR_FAILED);
        }
        Ok(self.next_key)
    }

    pub(super) fn resolve_grant(
        &self,
        key: usize,
        revision: u64,
        now_ms: u64,
    ) -> Result<&ArchiveGrant, &'static str> {
        if key == 0 || revision == 0 || self.revision == 0 {
            return Err("operation_restricted");
        }
        if revision != self.revision {
            return Err("conflict");
        }
        let grant = self.search_rows.get(&key).ok_or("operation_restricted")?;
        if now_ms >= self.search_expires_ms {
            return Err("conflict");
        }
        Ok(grant)
    }

    /// Builds the `archives` section for `action: "search", includeArchived: true`, minting
    /// fresh ephemeral read-only keys and invalidating any previous search grants.
    pub(super) fn build_archive_hits(
        &mut self,
        catalog: Option<&ProfileCatalog>,
        words: &[String],
        archived_picks: &[&SearchCandidate],
        snippets: &HashMap<String, SearchSnippet>,
        now_ms: u64,
    ) -> Result<Value, &'static str> {
        self.search_rows.clear();
        self.transcript = None;
        if self.revision == 0 {
            self.revision = 1;
        }
        let home = process_home_dir();
        let home_ref = home.as_deref();

        let Some(catalog) = catalog else {
            self.search_expires_ms = now_ms.saturating_add(SEARCH_GRANT_TTL_MS);
            return Ok(json!({
                "revision": self.revision,
                "items": [],
                "more": false,
            }));
        };

        let mut wire_items: Vec<Value> = Vec::new();
        let mut minted: Vec<(usize, ArchiveGrant)> = Vec::new();

        // 1. Archived message hits from `search-5.db`, deduplicated by session ID.
        let mut seen_msg_sessions: HashSet<&str> = HashSet::new();
        for pick in archived_picks.iter().take(MAX_ARCHIVE_MESSAGE_HITS) {
            let Some(record) = catalog.sessions.get(&pick.session_id) else {
                continue;
            };
            if parse_entry_id(&record.id).is_none() || !seen_msg_sessions.insert(record.id.as_str())
            {
                continue;
            }
            if !record.has_project_path
                || !matches!(record.origin.as_str(), "user" | "bot_main" | "bot_work")
                || !is_valid_agent_id(&record.agent_id)
                || is_fake_agent_id(&record.agent_id)
            {
                continue;
            }
            let harness = harness_of(&record.agent_id);
            if !is_valid_archive_wire_harness(harness) {
                continue;
            }
            let Some(root) = catalog.archive_root(record) else {
                continue;
            };
            let Some(snippet_row) = snippets.get(&pick.session_id) else {
                continue;
            };
            if snippet_row.role != "user" && snippet_row.role != "agent" {
                continue;
            }

            let redacted_snippet =
                redact_log_text_with_home(&snippet_row.snippet, home_ref, cfg!(windows));
            let clean_snip = clean_archive_label(&redacted_snippet);
            let snippet = if clean_snip.is_empty() {
                "••••".to_owned()
            } else {
                clean_snip
            };
            let matches = u32::try_from(pick.matches).unwrap_or(1).max(1);

            let key = self.mint_key()?;
            let grant = build_grant(catalog, record, root);
            let title = archive_item_title(record, home_ref);
            let project_name = archive_item_project_name(catalog, record, home_ref);

            minted.push((key, grant));
            wire_items.push(json!({
                "key": key,
                "title": title,
                "projectName": project_name,
                "agent": harness,
                "snippet": snippet,
                "matches": matches,
            }));
        }

        // 2. Archived title / metadata hits matching `sessions.listArchived({ query, limit: 50 })`.
        let mut title_candidates: Vec<(u64, &SessionMeta)> = Vec::new();
        for record in catalog.sessions.values() {
            if parse_entry_id(&record.id).is_none() {
                continue;
            }
            if !catalog.is_archived_list_eligible(record)? {
                continue;
            }
            // Top-level archived entries only (matching `listArchived` default `includeDescendants: false`).
            let Some(archived_at) = record.archived_at else {
                continue;
            };
            if let Some(pid) = record.parent_id.as_deref()
                && let Some(parent) = catalog.sessions.get(pid)
                && catalog.is_archived(parent)
            {
                continue;
            }
            if !matches_archive_metadata_query(catalog, record, words)? {
                continue;
            }
            title_candidates.push((archived_at, record));
        }

        title_candidates.sort_unstable_by(|(a_at, a_rec), (b_at, b_rec)| {
            b_at.cmp(a_at)
                .then_with(|| b_rec.id.encode_utf16().cmp(a_rec.id.encode_utf16()))
        });
        let more = title_candidates.len() > TITLE_PAGE_SIZE;
        title_candidates.truncate(TITLE_PAGE_SIZE);

        for (_, record) in title_candidates {
            let harness = harness_of(&record.agent_id);
            if !is_valid_archive_wire_harness(harness) {
                continue;
            }
            let key = self.mint_key()?;
            let grant = build_grant(catalog, record, record);
            let title = archive_item_title(record, home_ref);
            let project_name = archive_item_project_name(catalog, record, home_ref);

            minted.push((key, grant));
            wire_items.push(json!({
                "key": key,
                "title": title,
                "projectName": project_name,
                "agent": harness,
            }));
        }

        for (key, grant) in minted {
            self.search_rows.insert(key, grant);
        }
        self.search_expires_ms = now_ms.saturating_add(SEARCH_GRANT_TTL_MS);

        Ok(json!({
            "revision": self.revision,
            "items": wire_items,
            "more": more,
        }))
    }

    /// Handles `service: "sessions", data: { action: "archives", ... }` requests targeting
    /// read-only archive grants minted by `includeArchived: true` search.
    ///
    /// Callers combining search grants with Settings > Archived should gate dispatch with
    /// [`ArchiveSearchState::owns_request`] so Settings-owned requests route directly to the
    /// native archived library.
    pub(super) fn handle_archive_request(
        &mut self,
        profile: &Path,
        data: &Value,
        now_ms: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        check_cancelled(cancel)?;
        let Some(obj) = data.as_object() else {
            return Err("invalid_request");
        };
        if obj.get("action").and_then(Value::as_str) != Some("archives") {
            return Err("invalid_request");
        }

        match obj.get("request").and_then(Value::as_str) {
            Some("read") => self.handle_read(profile, obj, now_ms, cancel),
            Some("cancel") => self.handle_cancel(obj),
            Some("restore" | "review" | "delete") => {
                // Search grants are strictly read-only and must never authorize mutations.
                let references_search_key =
                    obj.get("keys")
                        .and_then(Value::as_array)
                        .is_some_and(|keys| {
                            keys.iter()
                                .filter_map(json_safe_nonneg_u64)
                                .filter_map(|k| usize::try_from(k).ok())
                                .any(|k| self.search_rows.contains_key(&k))
                        });
                let matches_rev = self.revision > 0
                    && obj
                        .get("revision")
                        .and_then(json_safe_nonneg_u64)
                        .is_some_and(|rev| rev == self.revision);
                if references_search_key || matches_rev {
                    return Err(ERR_RESTRICTED);
                }
                self.invalidate();
                Err(ERR_CONFLICT)
            }
            Some(
                "list" | "listTasks" | "restoreTask" | "group" | "project" | "reviewProject"
                | "removeProject",
            ) => {
                self.invalidate();
                Err("unsupported_op")
            }
            _ => Err("invalid_request"),
        }
    }

    fn handle_cancel(&mut self, obj: &Map<String, Value>) -> Result<Value, &'static str> {
        if obj
            .keys()
            .any(|k| k != "action" && k != "request" && k != "revision")
        {
            return Err("unexpected_field");
        }
        let Some(revision) = obj.get("revision").and_then(json_safe_nonneg_u64) else {
            return Err("invalid_request");
        };
        if self.revision == 0 || revision != self.revision {
            return Err(ERR_CONFLICT);
        }
        self.invalidate();
        Ok(json!({
            "action": "archives",
            "request": "cancel",
            "revision": self.revision,
        }))
    }

    fn handle_read(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        now_ms: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        check_cancelled(cancel)?;
        if obj.keys().any(|k| {
            !matches!(
                k.as_str(),
                "action" | "request" | "revision" | "key" | "older"
            )
        }) {
            return Err("unexpected_field");
        }
        let Some(revision) = obj.get("revision").and_then(json_safe_nonneg_u64) else {
            return Err("invalid_request");
        };
        let Some(key_u64) = obj.get("key").and_then(json_safe_nonneg_u64) else {
            return Err("invalid_request");
        };
        let Ok(key) = usize::try_from(key_u64) else {
            return Err("invalid_request");
        };
        let Some(older) = obj.get("older").and_then(Value::as_bool) else {
            return Err("invalid_request");
        };
        if self.revision == 0 || revision != self.revision {
            return Err(ERR_CONFLICT);
        }

        let continuing_open_transcript =
            older && self.transcript.as_ref().is_some_and(|t| t.key == key);
        if self.search_rows.contains_key(&key)
            && !continuing_open_transcript
            && now_ms >= self.search_expires_ms
        {
            self.invalidate();
            return Err("conflict");
        }

        let Some(grant) = self.search_rows.get(&key).cloned() else {
            return Err("operation_restricted");
        };

        if !validate_profile_root(profile)? {
            return Err("conflict");
        }

        // Pre-read integrity check: the session and its archive root must still be unchanged.
        verify_grant_against_profile(profile, &grant)?;

        let home = process_home_dir();
        let home_ref = home.as_deref();

        let mut transcript = if !older {
            let (rows, older_cursor) =
                read_transcript_window(profile, &grant, None, home_ref, cancel)?;
            ArchiveTranscript {
                key,
                older: older_cursor,
                rows,
            }
        } else {
            let Some(mut existing) = self.transcript.take() else {
                return Err("operation_restricted");
            };
            if existing.key != key {
                self.transcript = Some(existing);
                return Err("operation_restricted");
            }
            if existing.rows.is_empty() {
                let Some(before) = existing.older else {
                    self.transcript = Some(existing);
                    return Err("operation_restricted");
                };
                let (rows, next_older) =
                    match read_transcript_window(profile, &grant, Some(before), home_ref, cancel) {
                        Ok(result) => result,
                        Err(err) => {
                            self.transcript = Some(existing);
                            return Err(err);
                        }
                    };
                if let Some(next_pos) = next_older
                    && next_pos >= before
                {
                    return Err("conflict");
                }
                existing.rows = rows;
                existing.older = next_older;
            }
            existing
        };

        // Post-read TOCTOU check: ensure archival state did not change while reading threads.db.
        if let Err(err) = check_cancelled(cancel) {
            if older {
                self.transcript = Some(transcript);
            }
            return Err(err);
        }
        verify_grant_against_profile(profile, &grant)?;

        let entries = take_messages(&mut transcript);
        let more = !transcript.rows.is_empty() || transcript.older.is_some();
        self.transcript = Some(transcript);

        Ok(json!({
            "action": "archives",
            "request": "read",
            "key": key,
            "revision": self.revision,
            "entries": entries,
            "more": more,
        }))
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn export_transcript_older(transcript: &ArchiveTranscript) -> Option<u64> {
    let cursor = match transcript.rows.last() {
        Some(last) => last.pos.checked_add(1)?,
        None => transcript.older?,
    };
    if cursor < 0 {
        return None;
    }
    let u = cursor as u64;
    (u <= MAX_SAFE_INT).then_some(u)
}

fn encode_export_grant(key: u64, grant: &ArchiveGrant) -> Option<Value> {
    if parse_entry_id(&grant.session_id) != Some(grant.session_id.as_str()) {
        return None;
    }
    if !is_valid_agent_id(&grant.agent_id) || is_fake_agent_id(&grant.agent_id) {
        return None;
    }
    if !is_sha256_hex(&grant.signature) {
        return None;
    }
    if grant.project_path.len() > MAX_EXPORT_PROJECT_BYTES
        || grant.project_path.chars().any(char::is_control)
    {
        return None;
    }
    let mut obj = Map::with_capacity(6);
    obj.insert("key".to_owned(), json!(key));
    obj.insert("id".to_owned(), Value::String(grant.session_id.clone()));
    obj.insert(
        "signature".to_owned(),
        Value::String(grant.signature.clone()),
    );
    if let Some(ancestor) = grant.ancestor_signature.as_deref() {
        if !is_sha256_hex(ancestor) || ancestor == grant.signature {
            return None;
        }
        obj.insert("ancestor".to_owned(), Value::String(ancestor.to_owned()));
    }
    obj.insert("agent".to_owned(), Value::String(grant.agent_id.clone()));
    obj.insert(
        "project".to_owned(),
        Value::String(grant.project_path.clone()),
    );
    Some(Value::Object(obj))
}

fn build_grant(catalog: &ProfileCatalog, record: &SessionMeta, root: &SessionMeta) -> ArchiveGrant {
    ArchiveGrant {
        session_id: record.id.clone(),
        signature: catalog.archive_signature(record),
        ancestor_signature: (record.id != root.id).then(|| catalog.archive_signature(root)),
        agent_id: record.agent_id.clone(),
        project_path: record.project_path.clone(),
    }
}

fn verify_grant_against_profile(profile: &Path, grant: &ArchiveGrant) -> Result<(), &'static str> {
    let catalog = ProfileCatalog::load(profile)?;
    let Some(record) = catalog.sessions.get(&grant.session_id) else {
        return Err("conflict");
    };
    let Some(root) = catalog.archive_root(record) else {
        return Err("conflict");
    };
    if !record.has_project_path
        || record.agent_id != grant.agent_id
        || record.project_path != grant.project_path
        || catalog.archive_signature(record) != grant.signature
    {
        return Err("conflict");
    }
    match grant.ancestor_signature.as_deref() {
        Some(expected) => {
            if catalog.archive_signature(root) != expected {
                return Err("conflict");
            }
        }
        None => {
            if root.id != record.id {
                return Err("conflict");
            }
        }
    }
    Ok(())
}

fn archive_item_title(record: &SessionMeta, home: Option<&str>) -> String {
    record
        .effective_title()
        .map(|t| clean_archive_metadata(&t, home))
        .unwrap_or_default()
}

fn archive_item_project_name(
    catalog: &ProfileCatalog,
    record: &SessionMeta,
    home: Option<&str>,
) -> String {
    if catalog.is_scratch(record) || record.origin == "bot_main" {
        return String::new();
    }
    if let Some(owner) = catalog.owning_project(record) {
        let named = clean_archive_metadata(&owner.name, home);
        if !named.is_empty() {
            return named;
        }
        return archive_project_label(&owner.path, home);
    }
    let fallback_path = record
        .project_owner
        .as_deref()
        .unwrap_or(&record.project_path);
    archive_project_label(fallback_path, home)
}

fn matches_archive_metadata_query(
    catalog: &ProfileCatalog,
    record: &SessionMeta,
    words: &[String],
) -> Result<bool, &'static str> {
    if words.is_empty() {
        return Ok(true);
    }
    let title = record.effective_title().unwrap_or_default();
    let is_projectless = catalog.is_scratch(record) || record.origin == "bot_main";
    let project_label = if is_projectless {
        String::new()
    } else if let Some(owner) = catalog.owning_project(record) {
        if !owner.name.is_empty() {
            owner.name.clone()
        } else {
            leaf_dir(&owner.path).to_owned()
        }
    } else {
        leaf_dir(&record.project_path).to_owned()
    };
    let branch = record.branch.as_deref().unwrap_or("");
    let parent_title = match record
        .parent_id
        .as_deref()
        .and_then(|pid| catalog.sessions.get(pid))
    {
        Some(parent) => {
            if !catalog.is_bot_work_visible(parent)? {
                String::new()
            } else {
                parent.effective_title().unwrap_or_default()
            }
        }
        None => String::new(),
    };
    let description = record.description.as_deref().unwrap_or("");
    let bot_name = record.bot_name.as_deref().unwrap_or("");
    let bot_handle = record
        .bot_handle
        .as_deref()
        .map(|h| format!("@{h}"))
        .unwrap_or_default();

    let combined = format!(
        "{title}\n{project_label}\n{branch}\n{parent_title}\n{description}\n{bot_name}\n{bot_handle}"
    );
    let haystack = fold_bulk(&combined, true);
    Ok(words.iter().all(|w| haystack.contains(w.as_str())))
}

fn leaf_dir(raw_path: &str) -> &str {
    raw_path
        .split(['\\', '/'])
        .rfind(|part| !part.is_empty())
        .unwrap_or("")
}

const MAX_TRANSCRIPT_SCAN_CHUNKS: usize = 8;
const ARCHIVE_DISPLAY_KINDS_SQL: &str =
    "kind IN ('user', 'agent', 'tool', 'notice', 'bot_dispatch', 'bot_work_request')";

fn read_transcript_window(
    profile: &Path,
    grant: &ArchiveGrant,
    before: Option<i64>,
    home: Option<&str>,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<TranscriptMessage>, Option<i64>), &'static str> {
    check_cancelled(cancel)?;
    let Some(conn) = open_threads_db(profile)? else {
        return Ok((Vec::new(), None));
    };
    let schema = inspect_threads_schema(&conn)?;
    let Some(header) = read_thread_header(&conn, &grant.session_id)? else {
        return Ok((Vec::new(), None));
    };
    if header.agent_id != grant.agent_id {
        return Err("conflict");
    }
    let Ok(Value::Object(session_obj)) = serde_json::from_str::<Value>(&header.session_json) else {
        return Err("conflict");
    };
    if let Some(id_val) = session_obj.get("id")
        && id_val.as_str() != Some(grant.session_id.as_str())
    {
        return Err("conflict");
    }
    if let Some(agent_val) = session_obj.get("agentId")
        && agent_val.as_str() != Some(grant.agent_id.as_str())
    {
        return Err("conflict");
    }
    if let Some(project_val) = session_obj.get("projectPath")
        && project_val.as_str() != Some(grant.project_path.as_str())
    {
        return Err("conflict");
    }

    let limit = SNAPSHOT_WINDOW_ROWS + 1;
    let mut cursor = before;
    for _ in 0..MAX_TRANSCRIPT_SCAN_CHUNKS {
        check_cancelled(cancel)?;
        let mut raw_rows: Vec<(i64, String)> = Vec::new();
        let has_more = match (schema.has_json_zstd, cursor) {
            (true, None) => {
                let sql = format!(
                    "SELECT pos, json, json_zstd FROM entries \
                     WHERE session_id = ?1 AND {ARCHIVE_DISPLAY_KINDS_SQL} \
                     ORDER BY pos DESC LIMIT ?2"
                );
                let mut stmt = conn.prepare(&sql).map_err(|_| ERR_FAILED)?;
                let mut rows = stmt
                    .query(params![grant.session_id.as_str(), limit])
                    .map_err(|_| ERR_FAILED)?;
                collect_entry_rows(&mut rows, true, &mut raw_rows)?
            }
            (true, Some(bound)) => {
                let sql = format!(
                    "SELECT pos, json, json_zstd FROM entries \
                     WHERE session_id = ?1 AND pos < ?2 AND {ARCHIVE_DISPLAY_KINDS_SQL} \
                     ORDER BY pos DESC LIMIT ?3"
                );
                let mut stmt = conn.prepare(&sql).map_err(|_| ERR_FAILED)?;
                let mut rows = stmt
                    .query(params![grant.session_id.as_str(), bound, limit])
                    .map_err(|_| ERR_FAILED)?;
                collect_entry_rows(&mut rows, true, &mut raw_rows)?
            }
            (false, None) => {
                let sql = format!(
                    "SELECT pos, json FROM entries \
                     WHERE session_id = ?1 AND {ARCHIVE_DISPLAY_KINDS_SQL} \
                     ORDER BY pos DESC LIMIT ?2"
                );
                let mut stmt = conn.prepare(&sql).map_err(|_| ERR_FAILED)?;
                let mut rows = stmt
                    .query(params![grant.session_id.as_str(), limit])
                    .map_err(|_| ERR_FAILED)?;
                collect_entry_rows(&mut rows, false, &mut raw_rows)?
            }
            (false, Some(bound)) => {
                let sql = format!(
                    "SELECT pos, json FROM entries \
                     WHERE session_id = ?1 AND pos < ?2 AND {ARCHIVE_DISPLAY_KINDS_SQL} \
                     ORDER BY pos DESC LIMIT ?3"
                );
                let mut stmt = conn.prepare(&sql).map_err(|_| ERR_FAILED)?;
                let mut rows = stmt
                    .query(params![grant.session_id.as_str(), bound, limit])
                    .map_err(|_| ERR_FAILED)?;
                collect_entry_rows(&mut rows, false, &mut raw_rows)?
            }
        };

        raw_rows.reverse();
        let older = if has_more {
            raw_rows.first().map(|(pos, _)| *pos)
        } else {
            None
        };

        let mut messages = Vec::new();
        for (pos, decoded) in raw_rows {
            let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(&decoded) else {
                continue;
            };
            if let Some(projected) = project_archive_entry(pos, &entry, home) {
                messages.push(projected);
            }
        }

        if !messages.is_empty() || older.is_none() {
            return Ok((messages, older));
        }
        cursor = older;
    }

    Ok((Vec::new(), cursor))
}

fn collect_entry_rows(
    rows: &mut rusqlite::Rows<'_>,
    has_zstd_col: bool,
    out: &mut Vec<(i64, String)>,
) -> Result<bool, &'static str> {
    let mut has_more = false;
    while let Some(row) = rows.next().map_err(|_| ERR_FAILED)? {
        if out.len() >= SNAPSHOT_WINDOW_ROWS as usize {
            has_more = true;
            break;
        }
        let pos: i64 = row.get(0).map_err(|_| ERR_FAILED)?;
        let decoded = read_column(row, 1, has_zstd_col)?;
        out.push((pos, decoded));
    }
    Ok(has_more)
}

fn clean_single_line_raw(raw: &str, max_units: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_units));
    let mut in_space = false;
    let mut wrote = false;
    for ch in raw.chars() {
        if is_js_whitespace(ch)
            || ch.is_control()
            || ('\u{202A}'..='\u{202E}').contains(&ch)
            || ('\u{2066}'..='\u{2069}').contains(&ch)
        {
            if wrote {
                in_space = true;
            }
        } else {
            if in_space {
                out.push(' ');
                in_space = false;
            }
            out.push(ch);
            wrote = true;
        }
    }
    slice_utf16(&out, max_units).to_owned()
}

fn clean_multiline_raw(raw: &str, max_units: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(max_units));
    for ch in raw.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' || ch == '\t' {
            out.push(ch);
        } else if ch.is_control()
            || ('\u{202A}'..='\u{202E}').contains(&ch)
            || ('\u{2066}'..='\u{2069}').contains(&ch)
        {
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    trim_js(slice_utf16(&out, max_units)).to_owned()
}

/// Projects a single stored thread entry to a read-only archive transcript message, matching
/// `projectMessages` in `live-admin-archives.ts` + `projectTranscriptEntries` in `live-bots.ts`.
///
/// Never emits internal `approval`/`kettu` prompts, tool `rawInput`/`output`/diffs, or raw secrets.
fn project_archive_entry(
    pos: i64,
    entry: &Map<String, Value>,
    home: Option<&str>,
) -> Option<TranscriptMessage> {
    let id = entry.get("id").and_then(Value::as_str)?;
    if id.is_empty() || id.chars().any(char::is_control) {
        return None;
    }

    let (kind, raw_text): (&'static str, String) =
        match entry.get("kind").and_then(Value::as_str)? {
            "user" => {
                if entry.get("approval").is_some_and(|v| !v.is_null())
                    || entry.get("kettu").is_some_and(|v| !v.is_null())
                {
                    return None;
                }
                let content = entry.get("content").and_then(Value::as_array)?;
                let mut parts: Vec<&str> = Vec::new();
                let mut has_attachments = false;
                for item in content {
                    let Some(obj) = item.as_object() else {
                        continue;
                    };
                    match obj.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(t) = obj.get("text").and_then(Value::as_str)
                                && !trim_js(t).is_empty()
                            {
                                parts.push(t);
                            }
                        }
                        Some("ref") => {
                            if let Some(r) = obj.get("ref").and_then(Value::as_object)
                                && matches!(
                                    r.get("kind").and_then(Value::as_str),
                                    Some("link" | "attachment" | "image")
                                )
                            {
                                has_attachments = true;
                            }
                        }
                        _ => {}
                    }
                }
                let text = clean_multiline_raw(&parts.join("\n"), MAX_ENTRY_TEXT_UNITS);
                if text.is_empty() && !has_attachments {
                    return None;
                }
                ("user", text)
            }
            "agent" => {
                let md = entry.get("markdown").and_then(Value::as_str).unwrap_or("");
                let text = clean_multiline_raw(md, MAX_ENTRY_TEXT_UNITS);
                let streaming = entry.get("streaming").and_then(Value::as_bool) == Some(true);
                if text.is_empty() && !streaming {
                    return None;
                }
                ("agent", text)
            }
            "tool" => {
                // Only title/description is shown; rawInput, output, and diffs are never projected.
                let title = entry
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 140))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Tool".to_owned());
                let detail = entry
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 240))
                    .unwrap_or_default();
                let text = if detail.is_empty() { title } else { detail };
                ("tool", text)
            }
            "notice" => {
                let title = entry
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 180))
                    .unwrap_or_default();
                let detail = entry
                    .get("description")
                    .and_then(Value::as_str)
                    .map(|s| clean_multiline_raw(s, 600))
                    .unwrap_or_default();
                let cause = entry
                    .get("cause")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 64))
                    .unwrap_or_default();
                let is_error = entry.get("severity").and_then(Value::as_str) == Some("error")
                    || matches!(
                        cause.as_str(),
                        "turn_failed" | "out_of_credit" | "protocol_conversion_failed"
                    );
                if is_error {
                    let text = if !detail.is_empty() {
                        detail
                    } else if !title.is_empty() {
                        title
                    } else if !cause.is_empty() {
                        cause
                    } else {
                        "turn_failed".to_owned()
                    };
                    ("error", text)
                } else {
                    let text = if !detail.is_empty() {
                        detail
                    } else if !title.is_empty() {
                        title
                    } else {
                        "Notice".to_owned()
                    };
                    ("notice", text)
                }
            }
            "bot_dispatch" => {
                let title = entry
                    .get("title")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 140))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Work".to_owned());
                let project_name = entry
                    .get("projectName")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 120))
                    .unwrap_or_default();
                let text = if project_name.is_empty() {
                    title
                } else {
                    format!("{title} · {project_name}")
                };
                ("bot_dispatch", text)
            }
            "bot_work_request" => {
                let title = entry
                    .get("toolTitle")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 140))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "Approval".to_owned());
                let detail = entry
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(|s| clean_single_line_raw(s, 240))
                    .unwrap_or_default();
                let text = if detail.is_empty() { title } else { detail };
                ("bot_work_request", text)
            }
            _ => return None,
        };

    let redacted = redact_log_text_with_home(&raw_text, home, cfg!(windows));
    let final_text = if clean_archive_label(&redacted).is_empty() {
        "••••".to_owned()
    } else {
        redacted
    };
    Some(TranscriptMessage {
        pos,
        kind,
        text: final_text,
    })
}

fn take_messages(transcript: &mut ArchiveTranscript) -> Vec<Value> {
    let len = transcript.rows.len();
    let mut start = len;
    let mut bytes = 0usize;
    while start > 0 && len - start < MAX_TRANSCRIPT_PAGE_MESSAGES {
        let msg = &transcript.rows[start - 1];
        let encoded_len = serde_json::to_vec(&json!({ "kind": msg.kind, "text": msg.text }))
            .map(|v| v.len())
            .unwrap_or(MAX_TRANSCRIPT_PAGE_BYTES + 1);
        if bytes + encoded_len > MAX_TRANSCRIPT_PAGE_BYTES {
            break;
        }
        bytes += encoded_len;
        start -= 1;
    }
    transcript
        .rows
        .drain(start..)
        .map(|msg| json!({ "kind": msg.kind, "text": msg.text }))
        .collect()
}
