//! Settings archived session library and archived workflow tasks manager.
//!
//! Mirrors `ArchivedLibrary` in `native/desktop/preview/live-admin-archives.ts`,
//! `ArchivedList` in `src/agent-host/sessions/archived-list.ts`, and
//! `native/desktop/src/admin_live/archive.rs`.
//!
//! Security invariants:
//! - Issues unguessable random-offset integer keys; clients never supply raw session IDs
//!   or filesystem paths for listing, reading, restoring, or deleting sessions/projects.
//! - Enforces revision matching, two-step confirmation with single-use 60s nonces,
//!   and pre-/post-operation signature verification against `sessions.json` and `projects.json`.
//! - Redacts sensitive markers and home paths from archive labels and transcript messages.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Map, Value, json};

use super::{
    CONFLICT, FAILED, HOST_IS_WINDOWS, INVALID, MAX_JSON_BYTES, MAX_SESSIONS_JSON_BYTES, NOT_FOUND,
    RESTRICTED, ResultOf, UNEXPECTED, archive_sensitive_marker_re,
    check_regular_non_hardlinked_file, folder_name, has_control_char, json_safe_nonneg_u64,
    parse_entry_id, path_key, probe_rel_entry, random_uuid_v4, read_safe_json, sha256_hex,
    truncate_utf16, validate_profile_root, write_atomic_json,
};
use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use crate::desktop::{bots, catalog::session_write_guard, drafts, jobs, search};

const PAGE_SIZE: usize = 50;
const QUERY_UNITS: usize = 200;
const REVIEW_MS: u64 = 60_000;
const MAX_TRANSCRIPT_MESSAGES: usize = 60;
const MAX_TRANSCRIPT_BYTES: usize = 192 * 1024;
const SNAPSHOT_WINDOW_ROWS: i64 = 200;
const MAX_TRANSCRIPT_SCAN_CHUNKS: usize = 8;
const MAX_PROJECT_ARCHIVE_ITEMS: usize = 2000;
const MAX_DELETE_FAMILY: usize = 200;
const KEY_RANGE_MIN: u32 = 0x1000_0000;
const KEY_RANGE_SPAN: u32 = 0x7000_0000;
const THREAD_DB_SCHEMA_VERSION: i64 = 20;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 500;

/// Outcome of handling one `service: "sessions", action: "archives"` request.
pub struct ArchiveOutcome {
    pub reply: Value,
    /// User session IDs restored by `request: "restore"` (broker projects these into `Summary`
    /// rows and registers their handles in `Resume.sessions`).
    pub restored_user_ids: Vec<String>,
    /// True when `projects.json` or `sessions.json` was modified on disk.
    pub directory_mutated: bool,
    /// True when `projects.json` had an archived project removed.
    pub project_removed: bool,
    /// Out-of-band service notifications emitted (e.g. for `tasks` on `restoreTask`).
    pub events: Vec<(&'static str, Value)>,
}

impl ArchiveOutcome {
    fn plain(reply: Value) -> Self {
        Self {
            reply,
            restored_user_ids: Vec::new(),
            directory_mutated: false,
            project_removed: false,
            events: Vec::new(),
        }
    }
}

#[derive(Clone, Debug)]
struct Target {
    id: String,
    signature: String,
    sub_sessions: usize,
    deletable: bool,
    agent: String,
    project: String,
    owner: Option<String>,
    work_bot: Option<String>,
}

#[derive(Clone, Debug)]
struct TranscriptMessage {
    kind: &'static str,
    text: String,
}

#[derive(Debug)]
struct Transcript {
    key: usize,
    older: Option<i64>,
    rows: Vec<TranscriptMessage>,
}

#[derive(Clone, Debug)]
struct Review {
    nonce: String,
    expires: u64,
    selected: Vec<(usize, Target)>,
    families: HashMap<usize, String>,
}

#[derive(Clone, Debug)]
struct ProjectRemoval {
    handle: String,
    nonce: String,
    expires: u64,
    signature: String,
}

#[derive(Default)]
pub struct ArchivedLibrary {
    group: Option<&'static str>,
    rows: HashMap<usize, Target>,
    project_rows: HashMap<usize, Target>,
    archived_tasks: HashMap<String, String>,
    history: Option<Transcript>,
    projects: HashMap<usize, Option<String>>,
    agents: HashMap<usize, String>,
    project_keys: HashMap<Option<String>, usize>,
    agent_keys: HashMap<String, usize>,
    next_key: usize,
    revision: u64,
    tasks_revision: u64,
    cursor: Option<String>,
    filters: String,
    review: Option<Review>,
    removal: Option<ProjectRemoval>,
}

impl ArchivedLibrary {
    /// Returns true if this library currently holds an active revision matching `data["revision"]`
    /// or owns the key referenced by a `read` request. Used by the broker to distinguish
    /// Settings > Archived requests from Cmd+K read-only search grants.
    pub fn owns_request(&self, data: &Value) -> bool {
        let Some(obj) = data.as_object() else {
            return false;
        };
        match obj.get("request").and_then(Value::as_str) {
            Some(
                "list" | "listTasks" | "restoreTask" | "group" | "project" | "reviewProject"
                | "removeProject",
            ) => true,
            Some("read") => {
                let rev_ok = self.revision > 0
                    && obj.get("revision").and_then(json_safe_nonneg_u64) == Some(self.revision);
                let key_ok = obj
                    .get("key")
                    .and_then(json_safe_nonneg_u64)
                    .and_then(|k| usize::try_from(k).ok())
                    .is_some_and(|k| {
                        self.rows.contains_key(&k) || self.project_rows.contains_key(&k)
                    });
                rev_ok && key_ok
            }
            Some("cancel" | "review" | "delete" | "restore") => {
                self.revision > 0
                    && obj.get("revision").and_then(json_safe_nonneg_u64) == Some(self.revision)
            }
            _ => false,
        }
    }

    /// Handles one `action: "archives"` request.
    ///
    /// - `active_projects`: `(path, handle)` pairs from `Resume.projects`.
    /// - `archived_projects`: `path -> (archived_at, handle)` map from `Resume.archives`.
    /// - `turns_busy`: whether any active agent turn is running in the broker.
    #[allow(clippy::too_many_arguments)]
    pub fn handle(
        &mut self,
        profile: &Path,
        data: &Value,
        active_projects: &[(String, String)],
        archived_projects: &HashMap<String, (u64, String)>,
        locale: &str,
        now_ms: u64,
        turns_busy: bool,
    ) -> ResultOf<ArchiveOutcome> {
        let obj = data.as_object().ok_or(INVALID)?;
        if obj.get("action").and_then(Value::as_str) != Some("archives") {
            return Err(INVALID);
        }
        let req = obj.get("request").and_then(Value::as_str).ok_or(INVALID)?;

        if req == "listTasks" {
            return self.list_archived_tasks(profile, obj, active_projects, locale, now_ms);
        }
        if req == "restoreTask" {
            return self.restore_archived_task(profile, obj, active_projects, locale, now_ms);
        }
        if req == "list" {
            return self.list(profile, obj, active_projects);
        }

        let rev = obj
            .get("revision")
            .and_then(json_safe_nonneg_u64)
            .ok_or(CONFLICT)?;
        if self.revision == 0 || rev != self.revision {
            return Err(CONFLICT);
        }

        let prior_review = self.review.take();
        let prior_removal = self.removal.take();
        if req != "read" {
            self.history = None;
        }

        match req {
            "read" => self.read(profile, obj, archived_projects),
            "cancel" => {
                exact(obj, &["revision"])?;
                Ok(ArchiveOutcome::plain(json!({
                    "action": "archives",
                    "request": "cancel",
                    "revision": self.revision,
                })))
            }
            "project" => self.project_sessions(profile, obj, archived_projects),
            "group" => self.set_group(profile, obj),
            "reviewProject" => self.review_project(profile, obj, archived_projects, now_ms),
            "removeProject" => {
                if turns_busy {
                    return Err("session_busy");
                }
                self.remove_project(profile, obj, archived_projects, prior_removal, now_ms)
            }
            "review" => self.review_delete(profile, obj, now_ms),
            "delete" => {
                if turns_busy {
                    return Err("session_busy");
                }
                self.delete_selected(profile, obj, prior_review, now_ms)
            }
            "restore" => {
                if turns_busy {
                    return Err("session_busy");
                }
                self.restore_selected(profile, obj, now_ms)
            }
            _ => Err(INVALID),
        }
    }

    fn mint_key(&mut self) -> ResultOf<usize> {
        if self.next_key == 0 {
            let mut bytes = [0u8; 4];
            getrandom::fill(&mut bytes).map_err(|_| FAILED)?;
            let rand = u32::from_le_bytes(bytes);
            self.next_key = (KEY_RANGE_MIN + (rand % KEY_RANGE_SPAN)) as usize;
        }
        self.next_key = self.next_key.checked_add(1).ok_or(FAILED)?;
        Ok(self.next_key)
    }

    fn key_for_project(&mut self, project: Option<String>) -> ResultOf<usize> {
        if let Some(&existing) = self.project_keys.get(&project) {
            return Ok(existing);
        }
        let key = self.mint_key()?;
        self.project_keys.insert(project.clone(), key);
        self.projects.insert(key, project);
        Ok(key)
    }

    fn key_for_agent(&mut self, agent: String) -> ResultOf<usize> {
        if let Some(&existing) = self.agent_keys.get(&agent) {
            return Ok(existing);
        }
        let key = self.mint_key()?;
        self.agent_keys.insert(agent.clone(), key);
        self.agents.insert(key, agent);
        Ok(key)
    }

    fn load_group(&self, profile: &Path) -> ResultOf<&'static str> {
        if let Some(g) = self.group {
            return Ok(g);
        }
        let group_file = profile.join("archive-display.json");
        check_regular_non_hardlinked_file(&group_file)?;
        let Some((_, val)) = read_safe_json(profile, &["archive-display.json"], 64)? else {
            return Ok("date");
        };
        match val.as_str() {
            Some("date") => Ok("date"),
            Some("project") => Ok("project"),
            _ => Err(FAILED),
        }
    }

    fn project_item(
        &mut self,
        snap: &ArchiveSnapshot,
        record: &RawSession,
        parent_title: Option<&str>,
        sub_sessions: usize,
    ) -> ResultOf<(usize, Target, Value)> {
        if record.prepared
            || !matches!(record.origin.as_str(), "user" | "bot_main" | "bot_work")
            || !is_agent_id(&record.agent_id)
            || harness_of(&record.agent_id) == "fake-agent"
            || parse_entry_id(&record.id).is_none()
            || record.archived_at.is_none()
        {
            return Err(FAILED);
        }
        let is_scratch = snap.is_scratch(record);
        let p = if is_scratch || record.origin == "bot_main" {
            None
        } else {
            Some(
                snap.owning_project(record)
                    .map(|pr| pr.path.clone())
                    .or_else(|| record.project_owner.clone())
                    .unwrap_or_else(|| record.project_path.clone()),
            )
        };
        let key = self.mint_key()?;
        let project_key_id = self.key_for_project(p.clone())?;
        let project_name = match p.as_deref() {
            Some(path) => {
                let dir_name = snap
                    .find_project(path)
                    .map(|pr| clean_label(&pr.name))
                    .filter(|s| !s.is_empty());
                dir_name.unwrap_or_else(|| project_label(Some(path)))
            }
            None => String::new(),
        };
        let is_deletable = record.is_deletable();
        let target = Target {
            id: record.id.clone(),
            signature: record.signature(is_scratch),
            sub_sessions,
            deletable: is_deletable,
            agent: record.agent_id.clone(),
            project: record.project_path.clone(),
            owner: None,
            work_bot: (record.origin == "bot_work")
                .then(|| record.bot_id.clone())
                .flatten(),
        };

        let mut row = Map::new();
        row.insert("key".to_owned(), json!(key));
        row.insert(
            "title".to_owned(),
            json!(clean_label(
                record.effective_title().as_deref().unwrap_or("")
            )),
        );
        row.insert("project".to_owned(), json!(project_key_id));
        row.insert("projectName".to_owned(), json!(project_name));
        row.insert(
            "branch".to_owned(),
            json!(clean_label(record.branch.as_deref().unwrap_or(""))),
        );
        if record.origin == "bot_main" {
            let bot_name = clean_label(record.bot_name.as_deref().unwrap_or(""));
            row.insert(
                "mainBot".to_owned(),
                json!(if bot_name.is_empty() {
                    "Bot"
                } else {
                    &bot_name
                }),
            );
        }
        row.insert("agent".to_owned(), json!(harness_of(&record.agent_id)));
        row.insert(
            "archivedAt".to_owned(),
            json!(record.archived_at.unwrap_or(0)),
        );
        row.insert(
            "parent".to_owned(),
            json!(clean_label(parent_title.unwrap_or(""))),
        );
        row.insert("subSessions".to_owned(), json!(sub_sessions));
        row.insert("deletable".to_owned(), json!(is_deletable));
        if record.origin == "bot_work" {
            let bot_name = clean_label(record.bot_name.as_deref().unwrap_or(""));
            row.insert(
                "bot".to_owned(),
                json!(if bot_name.is_empty() {
                    "Bot"
                } else {
                    &bot_name
                }),
            );
        }

        Ok((key, target, Value::Object(row)))
    }

    fn list(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        active_projects: &[(String, String)],
    ) -> ResultOf<ArchiveOutcome> {
        let has_handle = obj.contains_key("projectHandle");
        if has_handle {
            exact(
                obj,
                &[
                    "query",
                    "project",
                    "agent",
                    "more",
                    "revision",
                    "projectHandle",
                ],
            )?;
        } else {
            exact(obj, &["query", "project", "agent", "more", "revision"])?;
        }
        let query = obj.get("query").and_then(Value::as_str).ok_or(INVALID)?;
        let query_utf16: usize = query.chars().map(char::len_utf16).sum();
        if query_utf16 > QUERY_UNITS || has_control_char(query) {
            return Err(INVALID);
        }
        let more = obj.get("more").and_then(Value::as_bool).ok_or(INVALID)?;
        let project = usize::try_from(
            obj.get("project")
                .and_then(json_safe_nonneg_u64)
                .ok_or(INVALID)?,
        )
        .map_err(|_| INVALID)?;
        let agent = usize::try_from(
            obj.get("agent")
                .and_then(json_safe_nonneg_u64)
                .ok_or(INVALID)?,
        )
        .map_err(|_| INVALID)?;
        let revision = obj
            .get("revision")
            .and_then(json_safe_nonneg_u64)
            .ok_or(INVALID)?;

        let mut resolved_project = project;
        if has_handle {
            if more || project != 0 {
                return Err(INVALID);
            }
            match obj.get("projectHandle") {
                Some(Value::Null) => {
                    resolved_project = self.key_for_project(None)?;
                }
                Some(Value::String(h)) if !h.is_empty() && h.len() <= 64 => {
                    let (path, _) = active_projects
                        .iter()
                        .find(|(_, handle)| handle == h)
                        .ok_or(RESTRICTED)?;
                    resolved_project = self.key_for_project(Some(path.clone()))?;
                }
                _ => return Err(INVALID),
            }
        }
        if (resolved_project != 0 && !self.projects.contains_key(&resolved_project))
            || (agent != 0 && !self.agents.contains_key(&agent))
        {
            return Err(RESTRICTED);
        }

        let filters = format!("{query}\0{resolved_project}\0{agent}");
        if more && (self.cursor.is_none() || self.filters != filters || revision != self.revision) {
            return Err(CONFLICT);
        }

        self.history = None;
        self.review = None;
        self.removal = None;

        let group = self.load_group(profile)?;
        let snap = ArchiveSnapshot::load(profile)?;

        let project_filter = if resolved_project == 0 {
            None
        } else {
            Some(
                self.projects
                    .get(&resolved_project)
                    .cloned()
                    .unwrap_or(None),
            )
        };
        let agent_filter = if agent == 0 {
            None
        } else {
            self.agents.get(&agent).cloned()
        };
        let cursor = if more { self.cursor.as_deref() } else { None };
        let page = snap.list_archived(
            query.trim(),
            project_filter.as_ref().map(|o| o.as_deref()),
            agent_filter.as_deref(),
            cursor,
            PAGE_SIZE,
        );

        let mut existing_ids: HashSet<String> = if more {
            self.rows.values().map(|r| r.id.clone()).collect()
        } else {
            HashSet::new()
        };
        let mut projected_items = Vec::with_capacity(page.items.len());
        for (rec, parent_title, sub_count) in &page.items {
            if !existing_ids.insert(rec.id.clone()) {
                return Err(CONFLICT);
            }
            projected_items.push(self.project_item(
                &snap,
                rec,
                parent_title.as_deref(),
                *sub_count,
            )?);
        }

        let mut wire_projects = Vec::with_capacity(page.project_facets.len());
        for (proj_path, count) in page.project_facets {
            let key = self.key_for_project(proj_path.clone())?;
            let label = match proj_path.as_deref() {
                Some(p) => snap
                    .find_project(p)
                    .map(|pr| clean_label(&pr.name))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| project_label(Some(p))),
                None => String::new(),
            };
            wire_projects.push(json!({ "key": key, "label": label, "count": count }));
        }

        let mut wire_agents = Vec::with_capacity(page.agent_facets.len());
        for (agent_id, count) in page.agent_facets {
            let key = self.key_for_agent(agent_id.clone())?;
            wire_agents.push(json!({
                "key": key,
                "label": clean_label(&agent_id),
                "count": count,
            }));
        }

        if !more {
            self.rows.clear();
            self.project_rows.clear();
        }
        let mut wire_items = Vec::with_capacity(projected_items.len());
        for (key, target, row) in projected_items {
            self.rows.insert(key, target);
            wire_items.push(row);
        }
        self.cursor = page.next_cursor;
        self.filters = filters;
        self.group = Some(group);
        self.revision += 1;

        let mut reply = Map::new();
        reply.insert("action".to_owned(), json!("archives"));
        reply.insert("request".to_owned(), json!("list"));
        reply.insert("revision".to_owned(), json!(self.revision));
        reply.insert("more".to_owned(), json!(self.cursor.is_some()));
        reply.insert("group".to_owned(), json!(group));
        reply.insert("projects".to_owned(), Value::Array(wire_projects));
        reply.insert("agents".to_owned(), Value::Array(wire_agents));
        if has_handle {
            reply.insert("selectedProject".to_owned(), json!(resolved_project));
        }
        reply.insert("total".to_owned(), json!(page.total));
        reply.insert("totalArchived".to_owned(), json!(page.total_archived));
        reply.insert("items".to_owned(), Value::Array(wire_items));
        Ok(ArchiveOutcome::plain(Value::Object(reply)))
    }

    fn set_group(&mut self, profile: &Path, obj: &Map<String, Value>) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "group"])?;
        let group = match obj.get("group").and_then(Value::as_str) {
            Some("date") => "date",
            Some("project") => "project",
            _ => return Err(INVALID),
        };
        let group_file = profile.join("archive-display.json");
        check_regular_non_hardlinked_file(&group_file)?;
        let before = super::read_safe_file_bytes(profile, &["archive-display.json"], 64)?;
        write_atomic_json(
            profile,
            &["archive-display.json"],
            &json!(group),
            before.as_deref(),
            64,
        )?;
        self.group = Some(group);
        Ok(ArchiveOutcome::plain(json!({
            "action": "archives",
            "request": "group",
            "revision": self.revision,
            "group": group,
        })))
    }

    fn project_sessions(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        archived_projects: &HashMap<String, (u64, String)>,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "handle"])?;
        let handle = obj
            .get("handle")
            .and_then(Value::as_str)
            .filter(|h| !h.is_empty() && h.len() <= 64)
            .ok_or(INVALID)?;
        let (stored_path, stored_archived_at) =
            find_archived_project_handle(archived_projects, handle).ok_or(RESTRICTED)?;

        let snap = ArchiveSnapshot::load(profile)?;
        let proj = snap.find_project(&stored_path).ok_or(CONFLICT)?;
        if proj.archived_at != Some(stored_archived_at) {
            return Err(CONFLICT);
        }

        let page = snap.list_archived(
            "",
            Some(Some(&stored_path)),
            None,
            None,
            MAX_PROJECT_ARCHIVE_ITEMS,
        );
        let mut entries = Vec::with_capacity(page.items.len());
        let mut seen = HashSet::new();
        for (rec, parent_title, sub_count) in &page.items {
            if !seen.insert(rec.id.clone()) {
                continue;
            }
            let belongs = path_key(&rec.project_path, HOST_IS_WINDOWS)
                == path_key(&stored_path, HOST_IS_WINDOWS)
                || rec.project_owner.as_deref().is_some_and(|o| {
                    path_key(o, HOST_IS_WINDOWS) == path_key(&stored_path, HOST_IS_WINDOWS)
                })
                || snap.owning_project(rec).is_some_and(|o| {
                    path_key(&o.path, HOST_IS_WINDOWS) == path_key(&stored_path, HOST_IS_WINDOWS)
                });
            if !belongs {
                return Err(CONFLICT);
            }
            let (key, mut target, row) =
                self.project_item(&snap, rec, parent_title.as_deref(), *sub_count)?;
            target.owner = Some(handle.to_owned());
            entries.push((key, target, row));
        }

        self.project_rows
            .retain(|_, t| t.owner.as_deref() != Some(handle));
        let mut wire_items = Vec::with_capacity(entries.len());
        for (key, target, row) in entries {
            self.project_rows.insert(key, target);
            wire_items.push(row);
        }
        Ok(ArchiveOutcome::plain(json!({
            "action": "archives",
            "request": "project",
            "handle": handle,
            "revision": self.revision,
            "items": wire_items,
        })))
    }

    fn read(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        archived_projects: &HashMap<String, (u64, String)>,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "key", "older"])?;
        let key = usize::try_from(
            obj.get("key")
                .and_then(json_safe_nonneg_u64)
                .ok_or(INVALID)?,
        )
        .map_err(|_| INVALID)?;
        let older = obj.get("older").and_then(Value::as_bool).ok_or(INVALID)?;

        let target = self
            .rows
            .get(&key)
            .or_else(|| self.project_rows.get(&key))
            .cloned()
            .ok_or(RESTRICTED)?;
        if let Some(owner_handle) = target.owner.as_deref()
            && find_archived_project_handle(archived_projects, owner_handle).is_none()
        {
            return Err(RESTRICTED);
        }

        // Pre-read integrity verification.
        let snap = ArchiveSnapshot::load(profile)?;
        inspect_target(&snap, &target, false)?;

        let mut transcript = if !older {
            let (rows, older_cursor) = read_transcript_window(profile, &target, None)?;
            Transcript {
                key,
                older: older_cursor,
                rows,
            }
        } else {
            let Some(mut existing) = self.history.take() else {
                return Err(RESTRICTED);
            };
            if existing.key != key {
                self.history = Some(existing);
                return Err(RESTRICTED);
            }
            if existing.rows.is_empty() {
                let Some(before) = existing.older else {
                    self.history = Some(existing);
                    return Err(RESTRICTED);
                };
                let (rows, next_older) =
                    match read_transcript_window(profile, &target, Some(before)) {
                        Ok(res) => res,
                        Err(err) => {
                            self.history = Some(existing);
                            return Err(err);
                        }
                    };
                if let Some(next_pos) = next_older
                    && next_pos >= before
                {
                    return Err(CONFLICT);
                }
                existing.rows = rows;
                existing.older = next_older;
            }
            existing
        };

        // Post-read TOCTOU verification.
        let after_snap = ArchiveSnapshot::load(profile)?;
        inspect_target(&after_snap, &target, false)?;
        if let Some(owner_handle) = target.owner.as_deref()
            && find_archived_project_handle(archived_projects, owner_handle).is_none()
        {
            return Err(CONFLICT);
        }

        let entries = take_messages(&mut transcript);
        let more = !transcript.rows.is_empty() || transcript.older.is_some();
        self.history = Some(transcript);

        Ok(ArchiveOutcome::plain(json!({
            "action": "archives",
            "request": "read",
            "key": key,
            "revision": self.revision,
            "entries": entries,
            "more": more,
        })))
    }

    fn review_project(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        archived_projects: &HashMap<String, (u64, String)>,
        now_ms: u64,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "handle"])?;
        let handle = obj
            .get("handle")
            .and_then(Value::as_str)
            .filter(|h| !h.is_empty() && h.len() <= 64)
            .ok_or(INVALID)?;
        let info = inspect_archived_project(profile, archived_projects, handle)?;
        let nonce = random_uuid_v4()?;
        self.removal = Some(ProjectRemoval {
            handle: handle.to_owned(),
            nonce: nonce.clone(),
            expires: now_ms.saturating_add(REVIEW_MS),
            signature: info.signature,
        });
        Ok(ArchiveOutcome::plain(json!({
            "action": "archives",
            "request": "reviewProject",
            "revision": self.revision,
            "nonce": nonce,
            "handle": handle,
            "sessions": info.sessions,
            "running": info.running,
        })))
    }

    fn remove_project(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        archived_projects: &HashMap<String, (u64, String)>,
        removal: Option<ProjectRemoval>,
        now_ms: u64,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "nonce", "confirmed"])?;
        let removal = removal.ok_or(RESTRICTED)?;
        if obj.get("confirmed") != Some(&Value::Bool(true))
            || obj.get("nonce").and_then(Value::as_str) != Some(removal.nonce.as_str())
            || now_ms >= removal.expires
        {
            return Err(RESTRICTED);
        }
        let confirmed = inspect_archived_project(profile, archived_projects, &removal.handle)?;
        if confirmed.signature != removal.signature || now_ms >= removal.expires {
            return Err(CONFLICT);
        }

        remove_archived_project_on_disk(profile, &confirmed.path)?;

        self.rows.clear();
        self.project_rows.clear();
        self.cursor = None;
        self.revision += 1;
        Ok(ArchiveOutcome {
            reply: json!({
                "action": "archives",
                "request": "removeProject",
                "revision": self.revision,
            }),
            restored_user_ids: Vec::new(),
            directory_mutated: true,
            project_removed: true,
            events: Vec::new(),
        })
    }

    fn selection(&self, obj: &Map<String, Value>) -> ResultOf<Vec<(usize, Target)>> {
        let keys = obj.get("keys").and_then(Value::as_array).ok_or(INVALID)?;
        if keys.is_empty() || keys.len() > self.rows.len() {
            return Err(INVALID);
        }
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(keys.len());
        for raw_key in keys {
            let k = usize::try_from(json_safe_nonneg_u64(raw_key).ok_or(INVALID)?)
                .map_err(|_| INVALID)?;
            if !seen.insert(k) {
                return Err(INVALID);
            }
            let target = self.rows.get(&k).cloned().ok_or(RESTRICTED)?;
            out.push((k, target));
        }
        Ok(out)
    }

    fn review_delete(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        now_ms: u64,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "keys"])?;
        let selected = self.selection(obj)?;
        let snap = ArchiveSnapshot::load(profile)?;
        let mut families = HashMap::with_capacity(selected.len());
        for (key, target) in &selected {
            let sig = inspect_target(&snap, target, true)?;
            families.insert(*key, sig);
        }

        let mut work_bots: HashSet<String> = selected
            .iter()
            .filter_map(|(_, t)| t.work_bot.clone())
            .collect();
        let mut listed_bots = Vec::new();
        if !work_bots.is_empty()
            && let Ok(listed) = bots::service(profile, &json!({"action": "list"}))
            && let Some(arr) = listed.get("bots").and_then(Value::as_array)
        {
            for bot in arr {
                if let Some(id) = bot.get("id").and_then(Value::as_str)
                    && work_bots.remove(id)
                    && parse_entry_id(id).is_some()
                    && clean_label(&search::redact_tool_text(id)) == id
                {
                    listed_bots.push(id.to_owned());
                }
            }
        }

        let nonce = random_uuid_v4()?;
        let keys: Vec<usize> = selected.iter().map(|(k, _)| *k).collect();
        self.review = Some(Review {
            nonce: nonce.clone(),
            expires: now_ms.saturating_add(REVIEW_MS),
            selected,
            families,
        });
        Ok(ArchiveOutcome::plain(json!({
            "action": "archives",
            "request": "review",
            "nonce": nonce,
            "revision": self.revision,
            "keys": keys,
            "bots": listed_bots,
        })))
    }

    fn delete_selected(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        prior: Option<Review>,
        now_ms: u64,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "confirmed", "nonce"])?;
        if obj.get("confirmed") != Some(&Value::Bool(true)) {
            return Err(RESTRICTED);
        }
        let prior = prior.ok_or(RESTRICTED)?;
        if obj.get("nonce").and_then(Value::as_str) != Some(prior.nonce.as_str())
            || now_ms >= prior.expires
        {
            return Err(RESTRICTED);
        }
        let total = prior.selected.len();
        let mut done = Vec::new();
        for (key, target) in &prior.selected {
            let res = (|| -> ResultOf<()> {
                let snap = ArchiveSnapshot::load(profile)?;
                let family_sig = inspect_target(&snap, target, true)?;
                if prior.families.get(key).map(String::as_str) != Some(family_sig.as_str()) {
                    return Err(CONFLICT);
                }
                delete_archived_session_on_disk(profile, &target.id)
            })();
            if res.is_err() {
                break;
            }
            done.push(*key);
        }

        let mutated = !done.is_empty();
        self.rows.clear();
        self.project_rows.clear();
        self.cursor = None;
        self.revision += 1;
        Ok(ArchiveOutcome {
            reply: json!({
                "action": "archives",
                "request": "delete",
                "revision": self.revision,
                "done": done,
                "total": total,
                "restored": [],
            }),
            restored_user_ids: Vec::new(),
            directory_mutated: mutated,
            project_removed: false,
            events: Vec::new(),
        })
    }

    fn restore_selected(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        now_ms: u64,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["revision", "confirmed", "keys"])?;
        if obj.get("confirmed") != Some(&Value::Bool(true)) {
            return Err(RESTRICTED);
        }
        let selected = self.selection(obj)?;
        let total = selected.len();
        let mut done = Vec::new();
        let mut restored_user_ids = Vec::new();

        for (key, target) in &selected {
            let res = (|| -> ResultOf<bool> {
                let snap = ArchiveSnapshot::load(profile)?;
                inspect_target(&snap, target, false)?;
                unarchive_session_on_disk(profile, &target.id, now_ms)
            })();
            match res {
                Ok(is_user) => {
                    if is_user {
                        restored_user_ids.push(target.id.clone());
                    }
                    done.push(*key);
                }
                Err(_) => break,
            }
        }

        let mutated = !done.is_empty();
        self.rows.clear();
        self.project_rows.clear();
        self.cursor = None;
        self.revision += 1;
        Ok(ArchiveOutcome {
            reply: json!({
                "action": "archives",
                "request": "restore",
                "revision": self.revision,
                "done": done,
                "total": total,
                "restored": [],
            }),
            restored_user_ids,
            directory_mutated: mutated,
            project_removed: false,
            events: Vec::new(),
        })
    }

    fn list_archived_tasks(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        active_projects: &[(String, String)],
        locale: &str,
        now_ms: u64,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &[])?;
        let (raw, _) = jobs::service_with_events(
            profile,
            "tasks",
            &json!({"action": "list"}),
            Some(active_projects),
            locale,
            now_ms as i64,
        )?;
        let raw_tasks = raw.get("tasks").and_then(Value::as_array).ok_or(FAILED)?;
        let tasks = self.project_archived_tasks(profile, raw_tasks)?;
        self.tasks_revision += 1;
        Ok(ArchiveOutcome::plain(json!({
            "action": "archives",
            "request": "listTasks",
            "revision": self.tasks_revision,
            "tasks": tasks,
        })))
    }

    fn restore_archived_task(
        &mut self,
        profile: &Path,
        obj: &Map<String, Value>,
        active_projects: &[(String, String)],
        locale: &str,
        now_ms: u64,
    ) -> ResultOf<ArchiveOutcome> {
        exact(obj, &["taskId", "confirmed"])?;
        if obj.get("confirmed") != Some(&Value::Bool(true)) {
            return Err(RESTRICTED);
        }
        let task_id = obj
            .get("taskId")
            .and_then(Value::as_str)
            .and_then(parse_entry_id)
            .ok_or(INVALID)?
            .to_owned();
        let project_name = self
            .archived_tasks
            .get(&task_id)
            .cloned()
            .ok_or(RESTRICTED)?;

        let (updated, events) = jobs::service_with_events(
            profile,
            "tasks",
            &json!({ "action": "update", "taskId": task_id, "archived": false }),
            Some(active_projects),
            locale,
            now_ms as i64,
        )?;
        let task_obj = updated.get("task").unwrap_or(&updated);
        if task_obj.get("id").and_then(Value::as_str) != Some(task_id.as_str())
            || task_obj.get("archivedAt").is_some_and(|v| !v.is_null())
        {
            return Err(CONFLICT);
        }

        let (after_list, _) = jobs::service_with_events(
            profile,
            "tasks",
            &json!({"action": "list"}),
            Some(active_projects),
            locale,
            now_ms as i64,
        )?;
        let raw_tasks = after_list
            .get("tasks")
            .and_then(Value::as_array)
            .ok_or(FAILED)?;
        let tasks = self.project_archived_tasks(profile, raw_tasks)?;
        if tasks
            .iter()
            .any(|t| t.get("id").and_then(Value::as_str) == Some(task_id.as_str()))
        {
            return Err(CONFLICT);
        }
        self.tasks_revision += 1;
        Ok(ArchiveOutcome {
            reply: json!({
                "action": "archives",
                "request": "restoreTask",
                "revision": self.tasks_revision,
                "taskId": task_id,
                "projectName": project_name,
                "tasks": tasks,
            }),
            restored_user_ids: Vec::new(),
            directory_mutated: false,
            project_removed: false,
            events,
        })
    }

    fn project_archived_tasks(
        &mut self,
        profile: &Path,
        raw_list: &[Value],
    ) -> ResultOf<Vec<Value>> {
        let project_names = load_project_name_map(profile)?;
        let mut projected: Vec<(i64, Value, String, String)> = Vec::new();
        for t in raw_list {
            let Some(tobj) = t.as_object() else {
                continue;
            };
            let Some(arch_val) = tobj.get("archivedAt").filter(|v| !v.is_null()) else {
                continue;
            };
            let Some(id) = tobj
                .get("id")
                .and_then(Value::as_str)
                .and_then(parse_entry_id)
            else {
                continue;
            };
            let archived_at = arch_val
                .as_i64()
                .or_else(|| {
                    arch_val
                        .as_f64()
                        .filter(|f| f.is_finite())
                        .map(|f| f as i64)
                })
                .or_else(|| tobj.get("updatedAt").and_then(Value::as_i64))
                .unwrap_or(0);
            let raw_path = tobj
                .get("projectPath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let project_name = raw_path
                .and_then(|p| project_names.get(&path_key(p, HOST_IS_WINDOWS)))
                .map(|n| clean_label(n))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| project_label(raw_path));
            let status = match tobj.get("status").and_then(Value::as_str) {
                Some(s @ ("running" | "done" | "dropped" | "cancelled")) => s,
                _ => "done",
            };
            let steps = tobj
                .get("steps")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let step_done = steps
                .iter()
                .filter(|s| s.get("state").and_then(Value::as_str) == Some("done"))
                .count();
            let title = {
                let c = clean_label(tobj.get("title").and_then(Value::as_str).unwrap_or(""));
                if c.is_empty() { id.to_owned() } else { c }
            };
            let workflow_name = clean_label(
                tobj.get("workflowName")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            let val = json!({
                "id": id,
                "title": title,
                "workflowName": workflow_name,
                "status": status,
                "projectName": project_name,
                "archivedAt": archived_at,
                "stepDone": step_done,
                "stepTotal": steps.len(),
            });
            projected.push((archived_at, val, id.to_owned(), project_name));
        }
        projected.sort_by(|a, b| b.0.cmp(&a.0));
        self.archived_tasks.clear();
        let mut out = Vec::with_capacity(projected.len());
        for (_, val, id, pname) in projected {
            self.archived_tasks.insert(id, pname);
            out.push(val);
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Validation & redaction helpers
// ---------------------------------------------------------------------------

fn exact(obj: &Map<String, Value>, fields: &[&str]) -> ResultOf<()> {
    if obj
        .keys()
        .any(|k| k != "action" && k != "request" && !fields.contains(&k.as_str()))
    {
        return Err(UNEXPECTED);
    }
    Ok(())
}

pub(crate) fn clean_label(value: &str) -> String {
    if value.is_empty() || archive_sensitive_marker_re().is_match(value) {
        return String::new();
    }
    let replaced: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_utf16(&cleaned, 256)
}

fn project_label(raw_path: Option<&str>) -> String {
    let Some(p) = raw_path else {
        return String::new();
    };
    let tail = p
        .split(['/', '\\'])
        .rfind(|part| !part.is_empty())
        .unwrap_or("");
    clean_label(tail)
}

fn find_archived_project_handle(
    archived_projects: &HashMap<String, (u64, String)>,
    handle: &str,
) -> Option<(String, u64)> {
    archived_projects
        .iter()
        .find(|(_, (_, h))| h == handle)
        .map(|(path, (at, _))| (path.clone(), *at))
}

fn load_project_name_map(profile: &Path) -> ResultOf<HashMap<String, String>> {
    let mut map = HashMap::new();
    let Some((_, raw)) = read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)?
    else {
        return Ok(map);
    };
    if let Some(arr) = raw.get("projects").and_then(Value::as_array) {
        for p in arr {
            if let Some(path) = p.get("path").and_then(Value::as_str) {
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| folder_name(path, HOST_IS_WINDOWS));
                map.insert(path_key(path, HOST_IS_WINDOWS), name);
            }
        }
    }
    Ok(map)
}

// ---------------------------------------------------------------------------
// Profile snapshot for archived listing, inspection & signatures
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct RawProject {
    path: String,
    name: String,
    folders: Vec<String>,
    archived_at: Option<u64>,
}

#[derive(Clone)]
struct RawSession {
    id: String,
    origin: String,
    parent_id: Option<String>,
    agent_id: String,
    project_path: String,
    project_owner: Option<String>,
    scratch: bool,
    archived_at: Option<u64>,
    updated_at: u64,
    title: Option<String>,
    custom_title: Option<String>,
    description: Option<String>,
    branch: Option<String>,
    status: String,
    prepared: bool,
    has_side: bool,
    permission_count: usize,
    direct_permission_count: usize,
    work_pending: bool,
    has_background_work: bool,
    bot_id: Option<String>,
    bot_name: Option<String>,
    bot_handle: Option<String>,
    bot_request_id: Option<String>,
    has_non_empty_bot_main: bool,
}

impl RawSession {
    fn effective_title(&self) -> Option<String> {
        self.custom_title
            .as_deref()
            .or(self.title.as_deref())
            .map(str::to_owned)
    }

    fn signature(&self, is_scratch: bool) -> String {
        let canonical = json!([
            self.id,
            self.origin,
            self.parent_id,
            self.agent_id,
            self.project_path,
            self.project_owner,
            is_scratch,
            self.archived_at,
            self.updated_at,
            self.effective_title(),
            self.bot_id,
            self.bot_request_id,
        ])
        .to_string();
        sha256_hex(canonical.as_bytes())
    }

    fn is_deletable(&self) -> bool {
        !self.prepared
            && self.permission_count == 0
            && !self.work_pending
            && !self.has_background_work
            && self.direct_permission_count == 0
            && matches!(
                self.status.as_str(),
                "closed" | "failed" | "auth_required" | "ready"
            )
            && (self.origin != "bot_work" || self.bot_id.is_some())
    }

    fn is_running(&self) -> bool {
        matches!(
            self.status.as_str(),
            "running" | "starting" | "awaiting_permission"
        ) || self.permission_count > 0
            || self.direct_permission_count > 0
            || self.work_pending
            || self.has_background_work
    }
}

struct ArchiveSnapshot {
    projects: Vec<RawProject>,
    sessions: Vec<RawSession>,
    by_id: HashMap<String, usize>,
    children: HashMap<String, Vec<usize>>,
    scratch_roots: Vec<String>,
}

struct ArchivedPage<'a> {
    items: Vec<(&'a RawSession, Option<String>, usize)>,
    next_cursor: Option<String>,
    total: usize,
    total_archived: usize,
    project_facets: Vec<(Option<String>, usize)>,
    agent_facets: Vec<(String, usize)>,
}

impl ArchiveSnapshot {
    fn load(profile: &Path) -> ResultOf<Self> {
        let mut scratch_roots = vec![path_key(
            &profile.join("scratch").to_string_lossy(),
            HOST_IS_WINDOWS,
        )];
        if let Some((_, raw)) = read_safe_json(profile, &["settings.json"], MAX_JSON_BYTES)?
            && let Some(custom) = raw
                .pointer("/general/scratchRoot")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            scratch_roots.push(path_key(custom, HOST_IS_WINDOWS));
        }

        let mut projects = Vec::new();
        if let Some((_, raw)) =
            read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)?
        {
            let obj = raw.as_object().ok_or(FAILED)?;
            if obj.get("version").and_then(json_safe_nonneg_u64) != Some(1) {
                return Err(FAILED);
            }
            let arr = obj
                .get("projects")
                .and_then(Value::as_array)
                .ok_or(FAILED)?;
            for p in arr {
                let Some(pobj) = p.as_object() else {
                    continue;
                };
                let Some(path) = pobj.get("path").and_then(Value::as_str) else {
                    continue;
                };
                let name = pobj
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .unwrap_or_else(|| folder_name(path, HOST_IS_WINDOWS));
                let folders = pobj
                    .get("folders")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let archived_at = pobj.get("archivedAt").and_then(json_safe_nonneg_u64);
                projects.push(RawProject {
                    path: path.to_owned(),
                    name,
                    folders,
                    archived_at,
                });
            }
        }

        let mut sessions = Vec::new();
        if let Some((_, raw)) = read_safe_json(
            profile,
            &["state", "sessions.json"],
            MAX_SESSIONS_JSON_BYTES,
        )? {
            let obj = raw.as_object().ok_or(FAILED)?;
            if obj.get("version").and_then(json_safe_nonneg_u64) != Some(1) {
                return Err(FAILED);
            }
            let arr = obj
                .get("sessions")
                .and_then(Value::as_array)
                .ok_or(FAILED)?;
            for s in arr {
                let Some(rec) = s.as_object() else {
                    continue;
                };
                let Some(id) = rec.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let origin = rec
                    .get("origin")
                    .and_then(Value::as_str)
                    .unwrap_or("user")
                    .to_owned();
                let agent_id = rec
                    .get("agentId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let project_path = rec
                    .get("projectPath")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let project_owner = rec
                    .get("projectOwner")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let parent_id = rec
                    .get("parentId")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let scratch = rec.get("scratch").and_then(Value::as_bool).unwrap_or(false);
                let archived_at = rec.get("archivedAt").and_then(json_safe_nonneg_u64);
                let updated_at = rec
                    .get("updatedAt")
                    .and_then(json_safe_nonneg_u64)
                    .unwrap_or(0);
                let title = rec.get("title").and_then(Value::as_str).map(str::to_owned);
                let custom_title = rec
                    .get("customTitle")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let title_source = rec.get("titleSource").and_then(Value::as_str);
                let description = rec
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let branch = rec
                    .get("worktree")
                    .and_then(Value::as_object)
                    .and_then(|w| w.get("branch"))
                    .and_then(Value::as_str)
                    .or_else(|| rec.get("branch").and_then(Value::as_str))
                    .map(str::to_owned);
                let status = rec
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("closed")
                    .to_owned();
                let prepared = rec
                    .get("prepared")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let has_side = rec.get("side").is_some_and(|v| !v.is_null());
                let permission_count = rec
                    .get("waitingDecisions")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let work_pending = rec
                    .get("queue")
                    .and_then(Value::as_array)
                    .is_some_and(|a| !a.is_empty())
                    || rec
                        .get("pendingInterSession")
                        .and_then(Value::as_array)
                        .is_some_and(|a| !a.is_empty());
                let bot = rec.get("bot").and_then(Value::as_object);
                let bot_id = bot
                    .and_then(|b| b.get("botId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_name = bot
                    .and_then(|b| b.get("botName"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_handle = bot
                    .and_then(|b| b.get("botHandle"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let bot_request_id = bot
                    .and_then(|b| b.get("requestId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let has_non_empty_bot_main = origin == "bot_main"
                    && (rec.get("hasMessages").and_then(Value::as_bool) == Some(true)
                        || rec.get("lastTurn").is_some_and(|v| !v.is_null())
                        || rec.get("cache").is_some_and(|v| !v.is_null())
                        || work_pending
                        || custom_title.is_some()
                        || title_source == Some("agent"));
                sessions.push(RawSession {
                    id: id.to_owned(),
                    origin,
                    parent_id,
                    agent_id,
                    project_path,
                    project_owner,
                    scratch,
                    archived_at,
                    updated_at,
                    title,
                    custom_title,
                    description,
                    branch,
                    status,
                    prepared,
                    has_side,
                    permission_count,
                    direct_permission_count: 0,
                    work_pending,
                    has_background_work: false,
                    bot_id,
                    bot_name,
                    bot_handle,
                    bot_request_id,
                    has_non_empty_bot_main,
                });
            }
        }

        let mut by_id = HashMap::with_capacity(sessions.len());
        let mut children: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, s) in sessions.iter().enumerate() {
            by_id.insert(s.id.clone(), idx);
            if let Some(pid) = s.parent_id.as_deref()
                && pid != s.id
            {
                children.entry(pid.to_owned()).or_default().push(idx);
            }
        }

        Ok(Self {
            projects,
            sessions,
            by_id,
            children,
            scratch_roots,
        })
    }

    fn get(&self, id: &str) -> Option<&RawSession> {
        self.by_id.get(id).map(|&idx| &self.sessions[idx])
    }

    fn find_project(&self, raw_path: &str) -> Option<&RawProject> {
        let target = path_key(raw_path, HOST_IS_WINDOWS);
        self.projects
            .iter()
            .find(|p| path_key(&p.path, HOST_IS_WINDOWS) == target)
            .or_else(|| {
                self.projects.iter().find(|p| {
                    p.folders
                        .iter()
                        .any(|f| path_key(f, HOST_IS_WINDOWS) == target)
                })
            })
    }

    fn is_scratch(&self, record: &RawSession) -> bool {
        if record.scratch {
            return true;
        }
        let k = path_key(&record.project_path, HOST_IS_WINDOWS);
        let sep = if HOST_IS_WINDOWS { b'\\' } else { b'/' };
        self.scratch_roots.iter().any(|root| {
            k == *root
                || (k.len() > root.len()
                    && k.starts_with(root.as_str())
                    && k.as_bytes()[root.len()] == sep)
        })
    }

    fn owning_project(&self, record: &RawSession) -> Option<&RawProject> {
        let folder_key = path_key(&record.project_path, HOST_IS_WINDOWS);
        let starter = record.project_owner.as_deref().and_then(|owner| {
            let okey = path_key(owner, HOST_IS_WINDOWS);
            self.projects
                .iter()
                .find(|p| path_key(&p.path, HOST_IS_WINDOWS) == okey)
        });
        if let Some(proj) = starter
            && (path_key(&proj.path, HOST_IS_WINDOWS) == folder_key
                || proj
                    .folders
                    .iter()
                    .any(|f| path_key(f, HOST_IS_WINDOWS) == folder_key))
        {
            return Some(proj);
        }
        self.find_project(&record.project_path).or(starter)
    }

    fn archive_root<'a>(&'a self, record: &'a RawSession) -> Option<&'a RawSession> {
        let mut seen = HashSet::new();
        let mut node = Some(record);
        while let Some(cur) = node {
            if cur.prepared || !seen.insert(cur.id.as_str()) {
                return None;
            }
            if cur.archived_at.is_some() {
                return Some(cur);
            }
            node = cur.parent_id.as_deref().and_then(|pid| self.get(pid));
        }
        None
    }

    fn is_archived(&self, record: &RawSession) -> bool {
        self.archive_root(record).is_some()
    }

    fn is_archived_list_origin(&self, record: &RawSession) -> bool {
        if record.prepared
            || record.has_side
            || !matches!(record.origin.as_str(), "user" | "bot_main" | "bot_work")
            || !is_agent_id(&record.agent_id)
            || harness_of(&record.agent_id) == "fake-agent"
        {
            return false;
        }
        if record.origin == "bot_main" && !record.has_non_empty_bot_main {
            return false;
        }
        true
    }

    fn count_archived_sub_sessions(&self, root_id: &str) -> usize {
        let mut visited = HashSet::from([root_id]);
        let mut stack = vec![root_id];
        let mut total = 0usize;
        while let Some(id) = stack.pop() {
            if let Some(kids) = self.children.get(id) {
                for &idx in kids {
                    let child = &self.sessions[idx];
                    if !visited.insert(child.id.as_str()) {
                        continue;
                    }
                    if child.prepared
                        || child.has_side
                        || matches!(
                            child.origin.as_str(),
                            "routine" | "task" | "bot_main" | "bot_work"
                        )
                    {
                        continue;
                    }
                    if child.origin != "subagent" {
                        total += 1;
                    }
                    stack.push(child.id.as_str());
                }
            }
        }
        total
    }

    fn collect_family<'a>(&'a self, root: &'a RawSession) -> Vec<&'a RawSession> {
        let mut out = Vec::new();
        let mut seen = HashSet::from([root.id.as_str()]);
        // Ancestors
        let mut parent = root.parent_id.as_deref();
        while let Some(pid) = parent {
            if !seen.insert(pid) {
                break;
            }
            if let Some(p) = self.get(pid) {
                out.push(p);
                parent = p.parent_id.as_deref();
            } else {
                break;
            }
        }
        // Descendants
        let mut queue = VecDeque::from([root.id.as_str()]);
        while let Some(cur) = queue.pop_front() {
            if let Some(kids) = self.children.get(cur) {
                for &idx in kids {
                    let child = &self.sessions[idx];
                    if seen.insert(child.id.as_str()) {
                        out.push(child);
                        queue.push_back(child.id.as_str());
                    }
                }
            }
        }
        out
    }

    fn list_archived(
        &self,
        query: &str,
        project_filter: Option<Option<&str>>,
        agent_filter: Option<&str>,
        cursor: Option<&str>,
        limit: usize,
    ) -> ArchivedPage<'_> {
        let words: Vec<String> = query
            .split_whitespace()
            .map(str::to_lowercase)
            .filter(|w| !w.is_empty())
            .collect();
        let project_filter_key: Option<Option<String>> = project_filter.map(|opt| {
            opt.map(|p| {
                let owner = self.find_project(p);
                path_key(owner.map_or(p, |pr| pr.path.as_str()), HOST_IS_WINDOWS)
            })
        });
        let parsed_cursor = cursor.and_then(|c| {
            let (at_s, id) = c.split_once(':')?;
            let at: u64 = at_s.parse().ok()?;
            (!id.is_empty()).then_some((at, id))
        });

        struct Candidate<'a> {
            rec: &'a RawSession,
            proj_path: Option<String>,
            proj_key: Option<String>,
            proj_label: String,
            parent_title: Option<String>,
            sort_at: u64,
        }

        let mut candidates = Vec::new();
        for rec in &self.sessions {
            if !self.is_archived_list_origin(rec) {
                continue;
            }
            let Some(archived_at) = rec.archived_at else {
                continue;
            };
            let parent = rec.parent_id.as_deref().and_then(|pid| self.get(pid));
            if parent.is_some_and(|p| self.is_archived(p)) {
                continue;
            }
            let is_projectless = self.is_scratch(rec) || rec.origin == "bot_main";
            let owner = if is_projectless {
                None
            } else {
                self.owning_project(rec)
            };
            let proj_path = if is_projectless {
                None
            } else {
                Some(
                    owner
                        .map(|o| o.path.clone())
                        .unwrap_or_else(|| rec.project_path.clone()),
                )
            };
            let proj_key = proj_path.as_deref().map(|p| path_key(p, HOST_IS_WINDOWS));
            let proj_label = if is_projectless {
                String::new()
            } else {
                owner
                    .map(|o| o.name.clone())
                    .unwrap_or_else(|| folder_name(&rec.project_path, HOST_IS_WINDOWS))
            };
            let parent_title = parent.map(|p| {
                p.effective_title()
                    .map(|t| t.trim().to_owned())
                    .unwrap_or_default()
            });
            candidates.push(Candidate {
                rec,
                proj_path,
                proj_key,
                proj_label,
                parent_title,
                sort_at: archived_at,
            });
        }

        let total_archived = candidates.len();
        let mut proj_facets: HashMap<Option<String>, (Option<String>, usize)> = HashMap::new();
        let mut agent_facets: HashMap<String, usize> = HashMap::new();
        let mut matched = Vec::new();

        for c in candidates {
            if !words.is_empty() {
                let title = c.rec.effective_title().unwrap_or_default();
                let branch = c.rec.branch.as_deref().unwrap_or("");
                let desc = c.rec.description.as_deref().unwrap_or("");
                let bot_name = c.rec.bot_name.as_deref().unwrap_or("");
                let bot_handle = c
                    .rec
                    .bot_handle
                    .as_deref()
                    .map(|h| format!("@{h}"))
                    .unwrap_or_default();
                let hay = format!(
                    "{title}\n{}\n{branch}\n{}\n{desc}\n{bot_name}\n{bot_handle}",
                    c.proj_label,
                    c.parent_title.as_deref().unwrap_or("")
                )
                .to_lowercase();
                if !words.iter().all(|w| hay.contains(w.as_str())) {
                    continue;
                }
            }
            let matches_project = match &project_filter_key {
                None => true,
                Some(None) => c.proj_key.is_none(),
                Some(Some(k)) => c.proj_key.as_deref() == Some(k.as_str()),
            };
            let matches_agent = agent_filter.is_none_or(|a| c.rec.agent_id == a);

            if matches_agent {
                proj_facets
                    .entry(c.proj_key.clone())
                    .and_modify(|e| e.1 += 1)
                    .or_insert_with(|| (c.proj_path.clone(), 1));
            }
            if matches_project {
                *agent_facets.entry(c.rec.agent_id.clone()).or_insert(0) += 1;
            }
            if matches_project && matches_agent {
                matched.push(c);
            }
        }

        matched.sort_by(|a, b| {
            b.sort_at
                .cmp(&a.sort_at)
                .then_with(|| b.rec.id.encode_utf16().cmp(a.rec.id.encode_utf16()))
        });
        let total = matched.len();

        let after_cursor: Vec<Candidate<'_>> = match parsed_cursor {
            Some((cur_at, cur_id)) => matched
                .into_iter()
                .filter(|item| {
                    item.sort_at < cur_at
                        || (item.sort_at == cur_at
                            && item
                                .rec
                                .id
                                .encode_utf16()
                                .cmp(cur_id.encode_utf16())
                                .is_lt())
                })
                .collect(),
            None => matched,
        };

        let has_more = after_cursor.len() > limit;
        let page_slice: Vec<Candidate<'_>> = after_cursor.into_iter().take(limit).collect();
        let next_cursor = has_more
            .then(|| {
                page_slice
                    .last()
                    .map(|l| format!("{}:{}", l.sort_at, l.rec.id))
            })
            .flatten();

        let items = page_slice
            .into_iter()
            .map(|c| {
                let subs = self.count_archived_sub_sessions(&c.rec.id);
                (c.rec, c.parent_title, subs)
            })
            .collect();

        let mut project_facets: Vec<(Option<String>, usize)> = proj_facets.into_values().collect();
        project_facets.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then_with(|| a.0.is_none().cmp(&b.0.is_none()))
                .then_with(|| {
                    a.0.as_deref()
                        .unwrap_or("")
                        .cmp(b.0.as_deref().unwrap_or(""))
                })
        });

        let mut agent_facets_vec: Vec<(String, usize)> = agent_facets.into_iter().collect();
        agent_facets_vec.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        ArchivedPage {
            items,
            next_cursor,
            total,
            total_archived,
            project_facets,
            agent_facets: agent_facets_vec,
        }
    }
}

fn inspect_target(snap: &ArchiveSnapshot, target: &Target, deleting: bool) -> ResultOf<String> {
    let summary = snap.get(&target.id).ok_or(CONFLICT)?;
    let root = snap.archive_root(summary).ok_or(CONFLICT)?;
    if summary.signature(snap.is_scratch(summary)) != target.signature || root.id != summary.id {
        return Err(CONFLICT);
    }
    if !deleting {
        return Ok(String::new());
    }
    let related = snap.collect_family(summary);
    if !target.deletable || !summary.is_deletable() || related.len() >= MAX_DELETE_FAMILY {
        return Err(RESTRICTED);
    }
    let mut ancestors = HashSet::new();
    let mut parent = summary.parent_id.as_deref();
    while let Some(pid) = parent {
        if !ancestors.insert(pid) {
            break;
        }
        let Some(entry) = related.iter().find(|item| item.id == pid) else {
            break;
        };
        if entry.archived_at.is_some() {
            return Err(CONFLICT);
        }
        parent = entry.parent_id.as_deref();
    }
    let children: Vec<&RawSession> = related
        .into_iter()
        .filter(|item| !ancestors.contains(item.id.as_str()))
        .collect();
    if children.iter().any(|item| !item.is_deletable()) {
        return Err(RESTRICTED);
    }
    if children
        .iter()
        .filter(|item| item.origin != "subagent")
        .count()
        != target.sub_sessions
    {
        return Err(CONFLICT);
    }
    let mut sigs: Vec<String> = children
        .iter()
        .map(|c| c.signature(snap.is_scratch(c)))
        .collect();
    sigs.sort();
    serde_json::to_string(&sigs).map_err(|_| FAILED)
}

struct ProjectInspect {
    path: String,
    sessions: usize,
    running: usize,
    signature: String,
}

fn inspect_archived_project(
    profile: &Path,
    archived_projects: &HashMap<String, (u64, String)>,
    handle: &str,
) -> ResultOf<ProjectInspect> {
    let (saved_path, saved_archived_at) =
        find_archived_project_handle(archived_projects, handle).ok_or(RESTRICTED)?;
    let snap = ArchiveSnapshot::load(profile)?;
    let saved_key = path_key(&saved_path, HOST_IS_WINDOWS);
    let matches: Vec<&RawProject> = snap
        .projects
        .iter()
        .filter(|p| path_key(&p.path, HOST_IS_WINDOWS) == saved_key)
        .collect();
    if matches.len() != 1 {
        return Err(CONFLICT);
    }
    let project = matches[0];
    if project.path != saved_path || project.archived_at != Some(saved_archived_at) {
        return Err(CONFLICT);
    }
    let mut roots = vec![project.path.clone()];
    for extra in &project.folders {
        if !roots
            .iter()
            .any(|r| path_key(r, HOST_IS_WINDOWS) == path_key(extra, HOST_IS_WINDOWS))
        {
            roots.push(extra.clone());
        }
    }
    let owned: Vec<&RawSession> = snap
        .sessions
        .iter()
        .filter(|row| {
            roots.iter().any(|r| {
                path_key(r, HOST_IS_WINDOWS) == path_key(&row.project_path, HOST_IS_WINDOWS)
            }) || row
                .project_owner
                .as_deref()
                .is_some_and(|o| path_key(o, HOST_IS_WINDOWS) == saved_key)
        })
        .collect();
    let affected = owned
        .iter()
        .filter(|s| !s.prepared && !matches!(s.origin.as_str(), "subagent" | "task" | "routine"))
        .count();
    let running = owned.iter().filter(|s| s.is_running()).count();
    let mut state: Vec<String> = owned
        .iter()
        .map(|row| {
            json!([
                row.signature(snap.is_scratch(row)),
                row.status,
                row.is_running()
            ])
            .to_string()
        })
        .collect();
    state.sort();
    let sig = json!([saved_path, saved_archived_at, project.name, roots, state]).to_string();
    Ok(ProjectInspect {
        path: saved_path,
        sessions: affected,
        running,
        signature: sig,
    })
}

// ---------------------------------------------------------------------------
// Read-only transcript window projection (`threads.db`)
// ---------------------------------------------------------------------------

fn read_transcript_window(
    profile: &Path,
    target: &Target,
    before: Option<i64>,
) -> ResultOf<(Vec<TranscriptMessage>, Option<i64>)> {
    if !validate_profile_root(profile)? {
        return Ok((Vec::new(), None));
    }
    let Some((db_path, meta)) = probe_rel_entry(profile, &["state", "threads.db"])? else {
        return Ok((Vec::new(), None));
    };
    if !meta.is_file() {
        return Err(FAILED);
    }
    let conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| FAILED)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| FAILED)?;
    conn.execute_batch("PRAGMA query_only = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| FAILED)?;
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|_| FAILED)?;
    if ver != THREAD_DB_SCHEMA_VERSION {
        return Err(FAILED);
    }

    let header: Option<(String, String)> = conn
        .query_row(
            "SELECT agent_id, session_json FROM threads WHERE session_id = ?1",
            params![&target.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok();
    let Some((agent_id, session_json)) = header else {
        return Ok((Vec::new(), None));
    };
    if agent_id != target.agent {
        return Err(CONFLICT);
    }
    if let Ok(Value::Object(sobj)) = serde_json::from_str::<Value>(&session_json) {
        if let Some(id_val) = sobj.get("id").and_then(Value::as_str)
            && id_val != target.id
        {
            return Err(CONFLICT);
        }
        if let Some(p_val) = sobj.get("projectPath").and_then(Value::as_str)
            && p_val != target.project
        {
            return Err(CONFLICT);
        }
    }

    let has_zstd: bool = conn
        .prepare("PRAGMA table_info(entries)")
        .map_err(|_| FAILED)?
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|_| FAILED)?
        .filter_map(Result::ok)
        .any(|c| c == "json_zstd");

    let limit = SNAPSHOT_WINDOW_ROWS + 1;
    let mut cursor = before;
    for _ in 0..MAX_TRANSCRIPT_SCAN_CHUNKS {
        let sql = match (cursor.is_some(), has_zstd) {
            (false, true) => {
                "SELECT pos, kind, json, json_zstd FROM entries
                 WHERE session_id = ?1
                 ORDER BY pos DESC LIMIT ?2"
            }
            (false, false) => {
                "SELECT pos, kind, json, NULL FROM entries
                 WHERE session_id = ?1
                 ORDER BY pos DESC LIMIT ?2"
            }
            (true, true) => {
                "SELECT pos, kind, json, json_zstd FROM entries
                 WHERE session_id = ?1 AND pos < ?2
                 ORDER BY pos DESC LIMIT ?3"
            }
            (true, false) => {
                "SELECT pos, kind, json, NULL FROM entries
                 WHERE session_id = ?1 AND pos < ?2
                 ORDER BY pos DESC LIMIT ?3"
            }
        };
        let mut stmt = conn.prepare(sql).map_err(|_| FAILED)?;
        let raw_rows: Vec<(i64, String, String, Option<Vec<u8>>)> = if let Some(b) = cursor {
            stmt.query_map(params![&target.id, b, limit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(|_| FAILED)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| FAILED)?
        } else {
            stmt.query_map(params![&target.id, limit], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(|_| FAILED)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| FAILED)?
        };

        let has_older = raw_rows.len() > SNAPSHOT_WINDOW_ROWS as usize;
        let mut slice = raw_rows;
        if has_older {
            slice.truncate(SNAPSHOT_WINDOW_ROWS as usize);
        }
        slice.reverse();
        let next_older = if has_older {
            slice.first().map(|r| r.0)
        } else {
            None
        };

        let mut messages = Vec::new();
        for (_, kind, plain, zstd_blob) in slice {
            let text_json = if !plain.is_empty() {
                plain
            } else if let Some(blob) = zstd_blob {
                let decoded = zstd::stream::decode_all(blob.as_slice()).map_err(|_| FAILED)?;
                String::from_utf8(decoded).map_err(|_| FAILED)?
            } else {
                continue;
            };
            let Ok(val) = serde_json::from_str::<Value>(&text_json) else {
                continue;
            };
            if let Some(msg) = project_transcript_entry(&kind, &val) {
                messages.push(msg);
            }
        }
        if !messages.is_empty() || next_older.is_none() {
            return Ok((messages, next_older));
        }
        cursor = next_older;
    }
    Ok((Vec::new(), cursor))
}

fn project_transcript_entry(kind: &str, entry: &Value) -> Option<TranscriptMessage> {
    let wire_kind: &'static str = match kind {
        "user" => "user",
        "agent" => "agent",
        "tool" => "tool",
        "notice" => "notice",
        "bot_dispatch" | "bot_work_request" => "notice",
        _ => return None,
    };
    let mut parts = Vec::new();
    if let Some(t) = entry.get("text").and_then(Value::as_str)
        && !t.trim().is_empty()
    {
        parts.push(t.trim().to_owned());
    }
    if let Some(title) = entry.get("title").and_then(Value::as_str)
        && wire_kind == "tool"
        && !title.trim().is_empty()
    {
        parts.push(title.trim().to_owned());
    }
    if let Some(content) = entry.get("content").and_then(Value::as_array) {
        for block in content {
            if let Some(t) = block.get("text").and_then(Value::as_str)
                && !t.trim().is_empty()
            {
                parts.push(t.trim().to_owned());
            }
        }
    }
    let joined = parts.join("\n");
    if joined.is_empty() {
        return None;
    }
    let redacted = search::redact_tool_text(&joined);
    let truncated = truncate_utf16(&redacted, 8_000);
    let text = if clean_label(&truncated).is_empty() {
        "••••".to_owned()
    } else {
        truncated
    };
    Some(TranscriptMessage {
        kind: wire_kind,
        text,
    })
}

fn take_messages(transcript: &mut Transcript) -> Vec<Value> {
    let rows = &mut transcript.rows;
    let mut start = rows.len();
    let mut bytes = 0usize;
    while start > 0 && rows.len() - start < MAX_TRANSCRIPT_MESSAGES {
        let row = &rows[start - 1];
        let val = json!({ "kind": row.kind, "text": row.text });
        let n = val.to_string().len();
        if bytes + n > MAX_TRANSCRIPT_BYTES {
            break;
        }
        bytes += n;
        start -= 1;
    }
    rows.drain(start..)
        .map(|row| json!({ "kind": row.kind, "text": row.text }))
        .collect()
}

// ---------------------------------------------------------------------------
// Safe on-disk mutations (unarchive, delete session, remove archived project)
// ---------------------------------------------------------------------------

fn unarchive_session_on_disk(profile: &Path, session_id: &str, now_ms: u64) -> ResultOf<bool> {
    let _guard = session_write_guard()?;
    let (before_bytes, mut raw) = read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    .ok_or(NOT_FOUND)?;
    let arr = raw
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .ok_or(FAILED)?;
    let row = arr
        .iter_mut()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(session_id))
        .ok_or(NOT_FOUND)?;
    let robj = row.as_object_mut().ok_or(FAILED)?;
    if robj.get("archivedAt").is_none_or(Value::is_null) {
        return Err(CONFLICT);
    }
    let is_user = robj.get("origin").and_then(Value::as_str) == Some("user");
    robj.remove("archivedAt");
    robj.remove("autoArchived");
    robj.insert("unarchivedAt".to_owned(), json!(now_ms));

    write_atomic_json(
        profile,
        &["state", "sessions.json"],
        &raw,
        Some(&before_bytes),
        MAX_SESSIONS_JSON_BYTES,
    )?;
    Ok(is_user)
}

fn delete_archived_session_on_disk(profile: &Path, session_id: &str) -> ResultOf<()> {
    let _guard = session_write_guard()?;
    let (before_bytes, mut raw) = read_safe_json(
        profile,
        &["state", "sessions.json"],
        MAX_SESSIONS_JSON_BYTES,
    )?
    .ok_or(NOT_FOUND)?;

    // Collect cascade IDs (root + all descendants).
    let snap = ArchiveSnapshot::load(profile)?;
    let root = snap.get(session_id).ok_or(NOT_FOUND)?;
    let mut cascade = HashSet::from([root.id.clone()]);
    let mut queue = VecDeque::from([root.id.as_str()]);
    while let Some(cur) = queue.pop_front() {
        if let Some(kids) = snap.children.get(cur) {
            for &idx in kids {
                let child = &snap.sessions[idx];
                if cascade.insert(child.id.clone()) {
                    queue.push_back(child.id.as_str());
                }
            }
        }
    }

    let arr = raw
        .get_mut("sessions")
        .and_then(Value::as_array_mut)
        .ok_or(FAILED)?;
    arr.retain(|r| {
        r.get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| !cascade.contains(id))
    });
    for row in arr.iter_mut() {
        if let Some(left) = row.get_mut("leftSubSessions").and_then(Value::as_array_mut) {
            left.retain(|v| v.as_str().is_none_or(|id| !cascade.contains(id)));
            if left.is_empty()
                && let Some(obj) = row.as_object_mut()
            {
                obj.remove("leftSubSessions");
            }
        }
    }

    write_atomic_json(
        profile,
        &["state", "sessions.json"],
        &raw,
        Some(&before_bytes),
        MAX_SESSIONS_JSON_BYTES,
    )?;

    // Best-effort cleanup of threads.db rows and plain-text drafts for deleted sessions.
    let ids: Vec<String> = cascade.into_iter().collect();
    let _ = delete_threads_rows(profile, &ids);
    for sid in &ids {
        let _ = drafts::purge_session(profile, sid);
    }
    Ok(())
}

fn remove_archived_project_on_disk(profile: &Path, project_path: &str) -> ResultOf<()> {
    let target_key = path_key(project_path, HOST_IS_WINDOWS);
    let (proj_before, mut proj_raw) =
        read_safe_json(profile, &["state", "projects.json"], MAX_JSON_BYTES)?.ok_or(NOT_FOUND)?;
    let projects_arr = proj_raw
        .get_mut("projects")
        .and_then(Value::as_array_mut)
        .ok_or(FAILED)?;
    let Some(idx) = projects_arr.iter().position(|p| {
        p.get("path")
            .and_then(Value::as_str)
            .is_some_and(|path| path_key(path, HOST_IS_WINDOWS) == target_key)
    }) else {
        return Err(NOT_FOUND);
    };
    if projects_arr[idx]
        .get("archivedAt")
        .is_none_or(Value::is_null)
    {
        return Err(CONFLICT);
    }
    let extra_folders: Vec<String> = projects_arr[idx]
        .get("folders")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| path_key(s, HOST_IS_WINDOWS))
                .collect()
        })
        .unwrap_or_default();
    let mut folder_keys = HashSet::from([target_key.clone()]);
    folder_keys.extend(extra_folders);

    // Prepare sessions.json cleanup for non-routine/non-task sessions belonging to this project.
    let _guard = session_write_guard()?;
    let snap = ArchiveSnapshot::load(profile)?;
    let mut removed_ids = HashSet::new();
    for s in &snap.sessions {
        if snap.is_scratch(s) {
            continue;
        }
        if matches!(s.origin.as_str(), "routine" | "task") {
            continue;
        }
        let belongs = snap
            .owning_project(s)
            .map(|o| path_key(&o.path, HOST_IS_WINDOWS) == target_key)
            .unwrap_or_else(|| {
                folder_keys.contains(&path_key(&s.project_path, HOST_IS_WINDOWS))
                    || s.project_owner
                        .as_deref()
                        .is_some_and(|o| path_key(o, HOST_IS_WINDOWS) == target_key)
            });
        if belongs {
            removed_ids.insert(s.id.clone());
        }
    }

    projects_arr.remove(idx);
    if let Some(pinned) = proj_raw.get_mut("pinned").and_then(Value::as_array_mut) {
        pinned.retain(|v| {
            v.as_str()
                .is_none_or(|p| path_key(p, HOST_IS_WINDOWS) != target_key)
        });
    }
    write_atomic_json(
        profile,
        &["state", "projects.json"],
        &proj_raw,
        Some(&proj_before),
        MAX_JSON_BYTES,
    )?;

    if !removed_ids.is_empty()
        && let Some((sess_before, mut sess_raw)) = read_safe_json(
            profile,
            &["state", "sessions.json"],
            MAX_SESSIONS_JSON_BYTES,
        )?
        && let Some(arr) = sess_raw.get_mut("sessions").and_then(Value::as_array_mut)
    {
        arr.retain(|r| {
            r.get("id")
                .and_then(Value::as_str)
                .is_none_or(|id| !removed_ids.contains(id))
        });
        let _ = write_atomic_json(
            profile,
            &["state", "sessions.json"],
            &sess_raw,
            Some(&sess_before),
            MAX_SESSIONS_JSON_BYTES,
        );
        let ids: Vec<String> = removed_ids.into_iter().collect();
        let _ = delete_threads_rows(profile, &ids);
        for sid in &ids {
            let _ = drafts::purge_session(profile, sid);
        }
    }

    Ok(())
}

fn delete_threads_rows(profile: &Path, ids: &[String]) -> ResultOf<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let Some((db_path, meta)) = probe_rel_entry(profile, &["state", "threads.db"])? else {
        return Ok(());
    };
    if !meta.is_file() {
        return Err(FAILED);
    }
    let mut conn = Connection::open_with_flags(
        &db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|_| FAILED)?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| FAILED)?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| FAILED)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|_| FAILED)?;
    let mut stmt = tx
        .prepare("DELETE FROM threads WHERE session_id = ?1")
        .map_err(|_| FAILED)?;
    for id in ids {
        stmt.execute(params![id]).map_err(|_| FAILED)?;
    }
    drop(stmt);
    tx.commit().map_err(|_| FAILED)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn archived_library_list_group_review_delete_and_restore_work_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        fs::create_dir_all(&state).unwrap();
        let proj_path = if HOST_IS_WINDOWS {
            r"C:\work\alpha"
        } else {
            "/work/alpha"
        };
        fs::write(
            state.join("projects.json"),
            json!({"version":1,"projects":[{"path":proj_path,"name":"Alpha"}]}).to_string(),
        )
        .unwrap();
        fs::write(
            state.join("sessions.json"),
            json!({
                "version": 1,
                "sessions": [
                    {
                        "id": "s-arch-1",
                        "origin": "user",
                        "agentId": "codex",
                        "projectPath": proj_path,
                        "title": "Old session",
                        "status": "closed",
                        "archivedAt": 5000,
                        "updatedAt": 4900
                    },
                    {
                        "id": "s-arch-2",
                        "origin": "user",
                        "agentId": "codex",
                        "projectPath": proj_path,
                        "title": "Second session",
                        "status": "closed",
                        "archivedAt": 6000,
                        "updatedAt": 5900
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let mut lib = ArchivedLibrary::default();
        let archived_projects = HashMap::new();
        let active_projects = vec![(proj_path.to_owned(), "h-proj".to_owned())];

        // 1. List
        let listed = lib
            .handle(
                tmp.path(),
                &json!({"action":"archives","request":"list","query":"","project":0,"agent":0,"more":false,"revision":0}),
                &active_projects,
                &archived_projects,
                "en",
                10_000,
                false,
            )
            .unwrap();
        assert_eq!(listed.reply["revision"], 1);
        assert_eq!(listed.reply["total"], 2);
        assert_eq!(listed.reply["group"], "date");
        let items = listed.reply["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let key1 = items[0]["key"].as_u64().unwrap();
        let key2 = items[1]["key"].as_u64().unwrap();

        // 2. Group toggle persists archive-display.json
        let grouped = lib
            .handle(
                tmp.path(),
                &json!({"action":"archives","request":"group","revision":1,"group":"project"}),
                &active_projects,
                &archived_projects,
                "en",
                10_100,
                false,
            )
            .unwrap();
        assert_eq!(grouped.reply["group"], "project");

        // 3. Review + Delete first item
        let reviewed = lib
            .handle(
                tmp.path(),
                &json!({"action":"archives","request":"review","revision":1,"keys":[key1]}),
                &active_projects,
                &archived_projects,
                "en",
                10_200,
                false,
            )
            .unwrap();
        let nonce = reviewed.reply["nonce"].as_str().unwrap().to_owned();
        let deleted = lib
            .handle(
                tmp.path(),
                &json!({"action":"archives","request":"delete","revision":1,"nonce":nonce,"confirmed":true}),
                &active_projects,
                &archived_projects,
                "en",
                10_300,
                false,
            )
            .unwrap();
        assert!(deleted.directory_mutated);
        assert_eq!(deleted.reply["done"], json!([key1]));
        assert_eq!(deleted.reply["revision"], 2);

        // 4. Re-list and restore remaining item
        let listed2 = lib
            .handle(
                tmp.path(),
                &json!({"action":"archives","request":"list","query":"","project":0,"agent":0,"more":false,"revision":2}),
                &active_projects,
                &archived_projects,
                "en",
                10_400,
                false,
            )
            .unwrap();
        assert_eq!(listed2.reply["total"], 1);
        assert_eq!(listed2.reply["group"], "project");
        let remaining_key = listed2.reply["items"][0]["key"].as_u64().unwrap();
        assert_ne!(remaining_key, key2);
        let restored = lib
            .handle(
                tmp.path(),
                &json!({"action":"archives","request":"restore","revision":3,"keys":[remaining_key],"confirmed":true}),
                &active_projects,
                &archived_projects,
                "en",
                10_500,
                false,
            )
            .unwrap();
        assert!(restored.directory_mutated);
        assert_eq!(restored.restored_user_ids, vec!["s-arch-1".to_owned()]);
        assert_eq!(restored.reply["done"], json!([remaining_key]));
    }
}
