//! Session-scoped desktop thread insights service (`insights` channel).
//!
//! Pure-Rust port of `native/desktop/preview/live-thread-insights.ts` matching the
//! GPUI wire contract in `native/desktop/src/thread_insights/model.rs`:
//! - `pageWindow` (latest snapshot page or bounded mid-thread window)
//! - `entry` (full entry inspection with bounded diff/markdown/ref content & locations)
//! - `modelRequestsOverview` (disk-backed Claude Code, Codex, and Pi/OMP request overviews)
//! - `outputs` (owner-filtered artifacts, dismissed-filtered GitHub references, reply, turnMs, plan)
//! - `outline` (user-message outline with Kettu preamble stripping and stored titles)
//! - `outlineTitles` (native lightweight model titling + SQLite persistence + 5m retry cooldown)
//! - `translateThought` (cached native lightweight model thought translation + fallback attribution)
//! - `usages` (batch session usage + OpenCode zero-placeholder handling + family rollup)
//! - `contextEstimates` (live Codex / Antigravity skill & MCP definition token estimates)

mod context_estimates;
pub(crate) mod light;
mod model_requests;
mod project;
mod store;
mod text;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use serde_json::{Map, Value, json};

use crate::desktop::history::json_safe_nonneg_i64;

pub use light::ThoughtTranslationOutcome;

use context_estimates::estimate_context;
use light::{
    PreparedLightPlan, SUMMARY_CHARS, SUMMARY_RETRY_MS, prepare_light_plan,
    run_prepared_outline_titles, run_prepared_translate_thought, summary_prompt,
    thought_translation_prompt,
};
use model_requests::read_overview;
use project::{
    MAX_OUTLINE_ENTRIES, MAX_TITLE_CHARS, MAX_WINDOW_ENTRIES, project_full_entry,
    project_outline_entry, project_outputs, project_overview, project_session_usage_row,
    project_window_entry, rollup_wire_usages,
};
use store::{
    SessionCatalog, find_entry_id_by_anchor, inspect_schema, is_fake_agent, open_threads_readonly,
    read_entry, read_latest_page, read_outline, read_outputs, read_page_window, read_session_model,
    read_thread_stats_overview, read_usages, set_outline_titles, signed_in_account_id,
    validate_profile_root,
};
use text::{
    THOUGHT_TRANSLATE_MAX_CHARS, message_anchor, parse_anchor, parse_entry_id, parse_handle,
    parse_language, parse_session_id, safe_block, safe_line,
};

const MAX_USAGES_HANDLES: usize = 100;
const MAX_OUTPUTS_CACHE: usize = 80;
const MAX_THOUGHT_CACHE: usize = 200;
const MAX_ANCHOR_SESSIONS: usize = 64;
const MAX_ANCHORS_PER_SESSION: usize = 2_000;

/// Context supplied by the desktop broker for a single `insights` service call.
pub struct InsightsContext<'a> {
    pub profile: &'a Path,
    pub raw_settings: &'a Value,
    pub registered_settings: &'a Value,
    pub locale: &'a str,
    pub row_id: usize,
    /// Session id open on `row_id` (if any), regardless of whether it is still listed.
    pub bound_session: Option<&'a str>,
    /// Active `(session_id, handle)` pairs registered in the broker session directory.
    pub active_sessions: &'a [(String, String)],
    /// Archived `(session_id, handle)` lookup for archived session handles.
    pub archived_lookup: &'a dyn Fn(&str) -> Option<&'a str>,
    /// Whether `session_id` currently has a live running turn in the broker.
    pub is_live_session: &'a dyn Fn(&str) -> bool,
    pub now_ms: i64,
}

#[derive(Clone, Debug)]
struct CachedThought {
    translation: String,
    agent: String,
    model: Option<String>,
    fallback_from: Option<String>,
}

#[derive(Clone, Debug)]
struct CachedOutputs {
    updated_at: i64,
    account_id: Option<String>,
    is_live: bool,
    outputs: Value,
}

struct BoundedMap<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K, V> Default for BoundedMap<K, V> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<K, V> BoundedMap<K, V>
where
    K: Eq + std::hash::Hash + Clone,
{
    fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.map.get_mut(key)
    }

    fn insert_bounded(&mut self, key: K, value: V, max_entries: usize) {
        if self.map.contains_key(&key) {
            self.order.retain(|k| k != &key);
        } else {
            while self.map.len() >= max_entries {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.map.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    fn remove(&mut self, key: &K) -> Option<V> {
        let removed = self.map.remove(key);
        if removed.is_some() {
            self.order.retain(|k| k != key);
        }
        removed
    }

    fn retain_keys(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.map.retain(|k, _| keep(k));
        self.order.retain(|k| self.map.contains_key(k));
    }
}

/// Metadata kept on the broker thread while a slow insight worker runs.
#[derive(Clone, Debug)]
pub enum SlowInsightMetaKind {
    OutlineTitles {
        pos_anchors: HashMap<u64, String>,
    },
    TranslateThought {
        cache_key: String,
        entry_id: String,
        anchor: String,
        language: String,
        auto: bool,
    },
}

/// Session and request metadata captured during slow insight preparation.
#[derive(Clone, Debug)]
pub struct SlowInsightMeta {
    pub session_id: String,
    pub handle: String,
    pub requested_handle: Option<String>,
    pub had_catalog_record: bool,
    pub kind: SlowInsightMetaKind,
}

enum SlowInsightWorkKind {
    OutlineTitles {
        plan: PreparedLightPlan,
        asked: HashSet<u64>,
        prompt: String,
    },
    TranslateThought {
        plan: PreparedLightPlan,
        prompt: String,
    },
}

/// Prepared lightweight-model turn safe to run on a background worker thread.
pub struct SlowInsightWork {
    kind: SlowInsightWorkKind,
}

impl SlowInsightWork {
    /// Executes the prepared lightweight-model turn off the broker thread.
    pub fn run(self, cancel: &Arc<AtomicBool>) -> SlowInsightOutput {
        match self.kind {
            SlowInsightWorkKind::OutlineTitles {
                plan,
                asked,
                prompt,
            } => SlowInsightOutput::OutlineTitles(run_prepared_outline_titles(
                plan, &asked, &prompt, cancel,
            )),
            SlowInsightWorkKind::TranslateThought { plan, prompt } => {
                SlowInsightOutput::TranslateThought(run_prepared_translate_thought(
                    plan, &prompt, cancel,
                ))
            }
        }
    }

    fn run_sync(self) -> SlowInsightOutput {
        let cancel = Arc::new(AtomicBool::new(false));
        self.run(&cancel)
    }
}

/// Output produced by a background slow-insight worker thread.
#[derive(Clone, Debug)]
pub enum SlowInsightOutput {
    OutlineTitles(Result<Vec<(u64, String)>, &'static str>),
    TranslateThought(Result<ThoughtTranslationOutcome, &'static str>),
}

/// Result of preparing a slow insight (`outlineTitles` or `translateThought`).
pub enum PreparedSlowInsight {
    /// Request completed immediately (cache hit, subagent, retry cooldown,
    /// already titling, no untitled entries, or no available agent for outlineTitles).
    Immediate(Value),
    /// Request matches an already in-flight `translateThought` run; caller should
    /// attach a waiter to the existing worker instead of spawning a duplicate run.
    JoinThought {
        session_id: String,
        handle: String,
        requested_handle: Option<String>,
        cache_key: String,
        auto: bool,
    },
    /// Request validated and resolved a background worker task.
    Run {
        meta: SlowInsightMeta,
        work: SlowInsightWork,
    },
}

/// Stateful per-broker insights caches (anchor index, outline pos->anchor index,
/// bounded outputs & thought translation caches, and outline title retry cooldowns).
#[derive(Default)]
pub struct InsightsState {
    anchors_by_session: BoundedMap<String, BoundedMap<String, String>>,
    outline_pos_anchors: BoundedMap<String, HashMap<u64, String>>,
    handles_by_session: HashMap<String, String>,
    watched_sessions: HashSet<String>,
    outputs_cache: BoundedMap<String, CachedOutputs>,
    thought_cache: BoundedMap<String, CachedThought>,
    thought_auto_failed: BoundedMap<String, &'static str>,
    summary_failed_at: HashMap<String, i64>,
}

impl InsightsState {
    /// Invalidates cached outputs for `session_id` and returns a `stale` push event
    /// payload if the session was watched and has a known handle.
    pub fn mark_stale(
        &mut self,
        session_id: &str,
        entries_changed: bool,
        status_changed: bool,
    ) -> Option<Value> {
        if !self.watched_sessions.contains(session_id) {
            return None;
        }
        self.outputs_cache.remove(&session_id.to_owned());
        let handle = self.handles_by_session.get(session_id)?;
        let mut kinds: Vec<&'static str> = vec!["outputs"];
        if entries_changed {
            kinds.push("entries");
            kinds.push("outline");
        }
        if status_changed {
            kinds.push("modelRequestsOverview");
            kinds.push("contextEstimates");
            kinds.push("usages");
        }
        Some(json!({
            "event": "stale",
            "handle": handle,
            "kinds": kinds,
        }))
    }

    /// Clears all cached state for a removed session and returns a `cleared` push event
    /// payload if the session was watched and had a known handle.
    pub fn clear_session(&mut self, session_id: &str) -> Option<Value> {
        let key = session_id.to_owned();
        let was_watched = self.watched_sessions.remove(session_id);
        let handle = self.handles_by_session.remove(session_id);
        self.anchors_by_session.remove(&key);
        self.outline_pos_anchors.remove(&key);
        self.outputs_cache.remove(&key);
        self.summary_failed_at.remove(session_id);
        let thought_prefix = format!("{session_id}\0");
        self.thought_cache
            .retain_keys(|k| !k.starts_with(&thought_prefix));
        self.thought_auto_failed
            .retain_keys(|k| !k.starts_with(&thought_prefix));
        if was_watched {
            handle.map(|h| json!({ "event": "cleared", "handle": h }))
        } else {
            None
        }
    }

    fn remember_anchor(&mut self, session_id: &str, entry_id: &str) -> String {
        let anchor = message_anchor(session_id, entry_id);
        let sid_key = session_id.to_owned();
        if let Some(map) = self.anchors_by_session.get_mut(&sid_key) {
            map.insert_bounded(anchor.clone(), entry_id.to_owned(), MAX_ANCHORS_PER_SESSION);
        } else {
            let mut inner = BoundedMap::default();
            inner.insert_bounded(anchor.clone(), entry_id.to_owned(), MAX_ANCHORS_PER_SESSION);
            self.anchors_by_session
                .insert_bounded(sid_key, inner, MAX_ANCHOR_SESSIONS);
        }
        anchor
    }

    fn remember_outline_pos(&mut self, session_id: &str, pos: u64, anchor: &str) {
        let sid_key = session_id.to_owned();
        if let Some(map) = self.outline_pos_anchors.get_mut(&sid_key) {
            map.insert(pos, anchor.to_owned());
        } else {
            let mut inner = HashMap::new();
            inner.insert(pos, anchor.to_owned());
            self.outline_pos_anchors
                .insert_bounded(sid_key, inner, MAX_ANCHOR_SESSIONS);
        }
    }

    fn cached_entry_id(&self, session_id: &str, anchor: &str) -> Option<String> {
        self.anchors_by_session
            .get(&session_id.to_owned())
            .and_then(|map| map.get(&anchor.to_owned()))
            .cloned()
    }

    fn cached_outline_anchor(&self, session_id: &str, pos: u64) -> Option<String> {
        self.outline_pos_anchors
            .get(&session_id.to_owned())
            .and_then(|map| map.get(&pos))
            .cloned()
    }

    /// Executes one validated `insights` service request and returns the exact GPUI wire reply.
    pub fn handle(
        &mut self,
        ctx: &InsightsContext<'_>,
        data: &Value,
    ) -> Result<Value, &'static str> {
        if ctx.row_id > u32::MAX as usize {
            return Err("invalid_session_id");
        }
        let req = parse_request(data)?;
        let _ = validate_profile_root(ctx.profile)?;
        let catalog = SessionCatalog::load(ctx.profile)?;

        match req {
            ParsedRequest::PageWindow {
                handle,
                before,
                from,
                entry_id,
                anchor,
                align_turn,
            } => self.handle_page_window(
                ctx,
                &catalog,
                handle.as_deref(),
                before,
                from,
                entry_id.as_deref(),
                anchor.as_deref(),
                align_turn,
            ),
            ParsedRequest::Entry {
                handle,
                entry_id,
                anchor,
            } => self.handle_entry(
                ctx,
                &catalog,
                handle.as_deref(),
                entry_id.as_deref(),
                anchor.as_deref(),
            ),
            ParsedRequest::ModelRequestsOverview { handle } => {
                self.handle_model_requests_overview(ctx, &catalog, handle.as_deref())
            }
            ParsedRequest::Outputs { handle } => {
                self.handle_outputs(ctx, &catalog, handle.as_deref())
            }
            ParsedRequest::Outline { handle } => {
                self.handle_outline(ctx, &catalog, handle.as_deref())
            }
            ParsedRequest::OutlineTitles { handle } => {
                self.handle_outline_titles(ctx, &catalog, handle.as_deref())
            }
            ParsedRequest::TranslateThought {
                handle,
                entry_id,
                anchor,
                text,
                language,
                auto,
            } => self.handle_translate_thought(
                ctx,
                &catalog,
                handle.as_deref(),
                entry_id.as_deref(),
                anchor.as_deref(),
                text.as_deref(),
                language.as_deref(),
                auto,
            ),
            ParsedRequest::Usages { handles } => {
                self.handle_usages(ctx, &catalog, handles.as_deref())
            }
            ParsedRequest::ContextEstimates { handle } => {
                self.handle_context_estimates(ctx, &catalog, handle.as_deref())
            }
        }
    }

    fn resolve_target(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
        allow_archived: bool,
    ) -> Result<ResolvedSession, &'static str> {
        if let Some(h) = handle {
            let active_id = ctx
                .active_sessions
                .iter()
                .find(|(_, sess_handle)| sess_handle == h)
                .map(|(id, _)| id.as_str());
            let (session_id, from_archive) = match active_id {
                Some(id) => (id, false),
                None => match (ctx.archived_lookup)(h) {
                    Some(id) => (id, true),
                    None => return Err("not_found"),
                },
            };
            let record = catalog.sessions.get(session_id);
            if let Some(rec) = record
                && is_fake_agent(&rec.agent_id)
            {
                return Err("operation_restricted");
            }
            let archived =
                from_archive || record.is_some_and(|rec| catalog.is_effectively_archived(rec));
            if !allow_archived && archived {
                return Err("session_closed");
            }
            self.handles_by_session
                .insert(session_id.to_owned(), h.to_owned());
            self.watched_sessions.insert(session_id.to_owned());
            return Ok(ResolvedSession {
                id: session_id.to_owned(),
                handle: h.to_owned(),
            });
        }

        let Some(session_id) = ctx.bound_session.and_then(parse_session_id) else {
            return Err("session_not_started");
        };
        let is_listed = ctx.active_sessions.iter().any(|(id, _)| id == session_id);
        if !allow_archived && !is_listed {
            return Err("session_closed");
        }
        let record = catalog.sessions.get(session_id);
        if let Some(rec) = record {
            if is_fake_agent(&rec.agent_id) {
                return Err("operation_restricted");
            }
            if !allow_archived && catalog.is_effectively_archived(rec) {
                return Err("session_closed");
            }
        }
        let known_handle = ctx
            .active_sessions
            .iter()
            .find(|(id, _)| id == session_id)
            .map(|(_, h)| h.clone())
            .or_else(|| self.handles_by_session.get(session_id).cloned())
            .unwrap_or_default();
        if !known_handle.is_empty() {
            self.handles_by_session
                .insert(session_id.to_owned(), known_handle.clone());
        }
        self.watched_sessions.insert(session_id.to_owned());
        Ok(ResolvedSession {
            id: session_id.to_owned(),
            handle: known_handle,
        })
    }

    fn resolve_entry_id(
        &mut self,
        profile: &Path,
        session_id: &str,
        entry_id: Option<&str>,
        anchor: Option<&str>,
    ) -> Result<(String, String), &'static str> {
        if let Some(eid) = entry_id {
            let computed = self.remember_anchor(session_id, eid);
            if let Some(expected) = anchor
                && expected != computed
            {
                return Err("conflict");
            }
            return Ok((eid.to_owned(), computed));
        }
        let Some(anc) = anchor else {
            return Err("invalid_entry");
        };
        if let Some(cached) = self.cached_entry_id(session_id, anc) {
            return Ok((cached, anc.to_owned()));
        }
        let Some(conn) = open_threads_readonly(profile)? else {
            return Err("not_found");
        };
        let (matched, recent) =
            find_entry_id_by_anchor(&conn, session_id, anc, MAX_ANCHORS_PER_SESSION)?;
        for eid in recent {
            if parse_entry_id(&eid).is_ok() {
                self.remember_anchor(session_id, &eid);
            }
        }
        if let Some(eid) = matched {
            self.remember_anchor(session_id, &eid);
            return Ok((eid, anc.to_owned()));
        }
        Err("not_found")
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_page_window(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
        before: Option<u64>,
        from: Option<u64>,
        entry_id: Option<&str>,
        anchor: Option<&str>,
        align_turn: Option<bool>,
    ) -> Result<Value, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle, true)?;
        let record = catalog.sessions.get(&target.id);
        let is_live = (ctx.is_live_session)(&target.id);

        let resolved_entry_id = if before.is_some() && entry_id.is_none() && anchor.is_some() {
            Some(
                self.resolve_entry_id(ctx.profile, &target.id, None, anchor)?
                    .0,
            )
        } else {
            entry_id.map(str::to_owned)
        };

        let loaded = match open_threads_readonly(ctx.profile)? {
            None => store::LoadedWindow {
                entries: Vec::new(),
                older: None,
                newer: None,
            },
            Some(conn) => {
                let schema = inspect_schema(&conn)?;
                match before {
                    None => read_latest_page(&conn, schema, &target.id, record, is_live)?,
                    Some(b) => read_page_window(
                        &conn,
                        schema,
                        &target.id,
                        record,
                        b,
                        from,
                        resolved_entry_id.as_deref(),
                        align_turn.unwrap_or(true),
                        is_live,
                    )?,
                }
            }
        };

        let mut entries = Vec::with_capacity(loaded.entries.len().min(MAX_WINDOW_ENTRIES));
        let mut truncated = false;
        for raw in &loaded.entries {
            let Some((eid, projected)) = project_window_entry(raw, &target.id) else {
                continue;
            };
            self.remember_anchor(&target.id, &eid);
            if entries.len() >= MAX_WINDOW_ENTRIES {
                truncated = true;
                break;
            }
            entries.push(projected);
        }

        Ok(json!({
            "action": "pageWindow",
            "handle": target.handle,
            "entries": entries,
            "older": loaded.older,
            "newer": loaded.newer,
            "truncated": truncated,
        }))
    }

    fn handle_entry(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
        entry_id: Option<&str>,
        anchor: Option<&str>,
    ) -> Result<Value, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle, true)?;
        let (resolved_id, _) = self.resolve_entry_id(ctx.profile, &target.id, entry_id, anchor)?;
        let record = catalog.sessions.get(&target.id);
        let is_live = (ctx.is_live_session)(&target.id);

        let conn = open_threads_readonly(ctx.profile)?.ok_or("not_found")?;
        let schema = inspect_schema(&conn)?;
        let raw = read_entry(&conn, schema, &target.id, record, &resolved_id, is_live)?
            .ok_or("not_found")?;
        let (projected_id, entry) = project_full_entry(&raw, &target.id)?;
        self.remember_anchor(&target.id, &projected_id);

        Ok(json!({
            "action": "entry",
            "handle": target.handle,
            "entry": entry,
        }))
    }

    fn handle_model_requests_overview(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
    ) -> Result<Value, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle, true)?;
        let record = catalog.sessions.get(&target.id);
        let mut raw = match record {
            Some(rec) => {
                let parent_acp = catalog.root_parent_acp_id(rec);
                read_overview(rec, parent_acp)?
            }
            None => None,
        };
        if raw.is_none()
            && let Some(conn) = open_threads_readonly(ctx.profile)?
        {
            let schema = inspect_schema(&conn)?;
            raw = read_thread_stats_overview(&conn, schema, &target.id, record)?;
        }
        let overview = project_overview(raw.as_ref())?;
        Ok(json!({
            "action": "modelRequestsOverview",
            "handle": target.handle,
            "available": overview.is_some(),
            "overview": overview,
        }))
    }

    fn handle_outputs(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
    ) -> Result<Value, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle, true)?;
        let record = catalog.sessions.get(&target.id);
        let is_live = (ctx.is_live_session)(&target.id);
        let cloud_enabled = ctx
            .raw_settings
            .pointer("/cloud/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let account_id = signed_in_account_id(ctx.profile, cloud_enabled);

        if record.is_some_and(|r| !r.has_readable_stored_thread()) && !is_live {
            let empty = json!({
                "artifacts": [],
                "references": [],
                "reply": Value::Null,
                "turnMs": Value::Null,
                "plan": Value::Null,
                "turnStartedAt": Value::Null,
            });
            return Ok(json!({
                "action": "outputs",
                "handle": target.handle,
                "outputs": empty,
            }));
        }

        let Some(conn) = open_threads_readonly(ctx.profile)? else {
            let empty = json!({
                "artifacts": [],
                "references": [],
                "reply": Value::Null,
                "turnMs": Value::Null,
                "plan": Value::Null,
                "turnStartedAt": Value::Null,
            });
            return Ok(json!({
                "action": "outputs",
                "handle": target.handle,
                "outputs": empty,
            }));
        };
        let header_updated = store::read_thread_header(&conn, &target.id)?
            .map(|h| h.updated_at)
            .unwrap_or(0);
        if let Some(cached) = self.outputs_cache.get(&target.id)
            && cached.updated_at == header_updated
            && cached.account_id == account_id
            && cached.is_live == is_live
        {
            return Ok(json!({
                "action": "outputs",
                "handle": target.handle,
                "outputs": cached.outputs.clone(),
            }));
        }

        let schema = inspect_schema(&conn)?;
        let raw = read_outputs(
            &conn,
            schema,
            &target.id,
            record,
            account_id.as_deref(),
            is_live,
        )?;
        let outputs = project_outputs(&raw);
        self.outputs_cache.insert_bounded(
            target.id.clone(),
            CachedOutputs {
                updated_at: raw.updated_at,
                account_id,
                is_live,
                outputs: outputs.clone(),
            },
            MAX_OUTPUTS_CACHE,
        );

        Ok(json!({
            "action": "outputs",
            "handle": target.handle,
            "outputs": outputs,
        }))
    }

    fn handle_outline(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
    ) -> Result<Value, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle, true)?;
        let record = catalog.sessions.get(&target.id);
        let raw_rows = match open_threads_readonly(ctx.profile)? {
            None => Vec::new(),
            Some(conn) => {
                let schema = inspect_schema(&conn)?;
                read_outline(&conn, schema, &target.id, record)?.0
            }
        };

        let mut entries = Vec::with_capacity(raw_rows.len().min(MAX_OUTLINE_ENTRIES));
        let mut seen = HashSet::new();
        let mut truncated = false;
        for row in &raw_rows {
            let (eid, anchor, item) = project_outline_entry(row, &target.id)?;
            self.remember_anchor(&target.id, &eid);
            self.remember_outline_pos(&target.id, row.pos, &anchor);
            if !seen.insert(anchor) {
                continue;
            }
            if entries.len() >= MAX_OUTLINE_ENTRIES {
                truncated = true;
                break;
            }
            entries.push(item);
        }

        Ok(json!({
            "action": "outline",
            "handle": target.handle,
            "entries": entries,
            "truncated": truncated,
        }))
    }

    /// Returns true when `data` addresses one of the slow insight actions
    /// (`outlineTitles` or `translateThought`) eligible for worker dispatch.
    pub fn is_slow_action(data: &Value) -> bool {
        matches!(
            data.get("action").and_then(Value::as_str),
            Some("outlineTitles" | "translateThought")
        )
    }

    /// Re-verifies persisted session catalog state on completion so revoked,
    /// archived, deleted, or fake-agent sessions never commit stale results.
    pub fn verify_session_catalog(
        profile: &Path,
        session_id: &str,
        had_catalog_record: bool,
    ) -> Result<(), &'static str> {
        let _ = validate_profile_root(profile)?;
        let catalog = SessionCatalog::load(profile)?;
        match catalog.sessions.get(session_id) {
            Some(record) => {
                if is_fake_agent(&record.agent_id) {
                    return Err("operation_restricted");
                }
                if catalog.is_effectively_archived(record) {
                    return Err("session_closed");
                }
                Ok(())
            }
            None if had_catalog_record => Err("conflict"),
            None => Ok(()),
        }
    }

    /// Validates, authorizes, and prepares a slow insight (`outlineTitles` or
    /// `translateThought`) for non-blocking worker execution.
    pub fn prepare_slow(
        &mut self,
        ctx: &InsightsContext<'_>,
        data: &Value,
        is_outline_in_flight: &dyn Fn(&str) -> bool,
        is_thought_in_flight: &dyn Fn(&str) -> bool,
    ) -> Result<PreparedSlowInsight, &'static str> {
        if ctx.row_id > u32::MAX as usize {
            return Err("invalid_session_id");
        }
        let req = parse_request(data)?;
        let _ = validate_profile_root(ctx.profile)?;
        let catalog = SessionCatalog::load(ctx.profile)?;
        match req {
            ParsedRequest::OutlineTitles { handle } => {
                self.prepare_outline_titles(ctx, &catalog, handle, is_outline_in_flight)
            }
            ParsedRequest::TranslateThought {
                handle,
                entry_id,
                anchor,
                text,
                language,
                auto,
            } => self.prepare_translate_thought(
                ctx,
                &catalog,
                handle,
                entry_id.as_deref(),
                anchor.as_deref(),
                text.as_deref(),
                language.as_deref(),
                auto,
                is_thought_in_flight,
            ),
            _ => Err("invalid_request"),
        }
    }

    /// Commits a completed `outlineTitles` worker result (SQLite persistence and
    /// 5-minute retry cooldown) and builds the GPUI wire reply.
    pub fn commit_outline_titles(
        &mut self,
        profile: &Path,
        session_id: &str,
        handle: &str,
        pos_anchors: &HashMap<u64, String>,
        result: Result<Vec<(u64, String)>, &'static str>,
        now_ms: i64,
    ) -> Value {
        let generated = match result {
            Ok(titles) => {
                self.summary_failed_at.remove(session_id);
                titles
            }
            Err(_) => {
                self.summary_failed_at.insert(session_id.to_owned(), now_ms);
                return json!({
                    "action": "outlineTitles",
                    "handle": handle,
                    "titles": [],
                });
            }
        };

        let mut sanitized: Vec<(u64, String)> =
            Vec::with_capacity(generated.len().min(MAX_OUTLINE_ENTRIES));
        for (pos, raw_title) in generated.into_iter().take(MAX_OUTLINE_ENTRIES) {
            let clean = safe_line(&raw_title, MAX_TITLE_CHARS);
            if !clean.is_empty() {
                sanitized.push((pos, clean));
            }
        }

        let _ = set_outline_titles(profile, session_id, &sanitized);

        let mut wire_titles = Vec::with_capacity(sanitized.len());
        for (pos, clean) in sanitized {
            let anchor = pos_anchors
                .get(&pos)
                .cloned()
                .or_else(|| self.cached_outline_anchor(session_id, pos));
            let mut item = Map::new();
            item.insert("pos".to_owned(), json!(pos));
            item.insert("title".to_owned(), Value::String(clean));
            if let Some(anc) = anchor {
                item.insert("anchor".to_owned(), Value::String(anc));
            }
            wire_titles.push(Value::Object(item));
        }

        json!({
            "action": "outlineTitles",
            "handle": handle,
            "titles": wire_titles,
        })
    }

    /// Commits a completed `translateThought` worker result into the bounded
    /// translation cache (or auto-failure memory) and returns the outcome.
    pub fn commit_translate_thought(
        &mut self,
        cache_key: &str,
        record_auto_failure: bool,
        result: Result<ThoughtTranslationOutcome, &'static str>,
    ) -> Result<ThoughtTranslationOutcome, &'static str> {
        match result {
            Ok(outcome) => {
                self.thought_auto_failed.remove(&cache_key.to_owned());
                self.thought_cache.insert_bounded(
                    cache_key.to_owned(),
                    CachedThought {
                        translation: outcome.translation.clone(),
                        agent: outcome.agent.clone(),
                        model: outcome.model.clone(),
                        fallback_from: outcome.fallback_from.clone(),
                    },
                    MAX_THOUGHT_CACHE,
                );
                Ok(outcome)
            }
            Err(err) => {
                if record_auto_failure {
                    self.thought_auto_failed.insert_bounded(
                        cache_key.to_owned(),
                        err,
                        MAX_THOUGHT_CACHE,
                    );
                }
                Err(err)
            }
        }
    }

    /// Formats a `translateThought` GPUI wire reply for a validated caller.
    pub fn format_translate_thought_reply(
        handle: &str,
        entry_id: &str,
        anchor: &str,
        language: &str,
        outcome: &ThoughtTranslationOutcome,
        cached: bool,
    ) -> Value {
        json!({
            "action": "translateThought",
            "handle": handle,
            "entryId": entry_id,
            "anchor": anchor,
            "language": language,
            "translation": outcome.translation,
            "agent": outcome.agent,
            "model": outcome.model,
            "fallbackFrom": outcome.fallback_from,
            "cached": cached,
        })
    }

    fn prepare_outline_titles(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<String>,
        is_outline_in_flight: &dyn Fn(&str) -> bool,
    ) -> Result<PreparedSlowInsight, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle.as_deref(), false)?;
        let record = catalog.sessions.get(&target.id);
        let had_catalog_record = record.is_some();
        if record.is_some_and(|r| r.origin == "subagent") {
            return Ok(PreparedSlowInsight::Immediate(json!({
                "action": "outlineTitles",
                "handle": target.handle,
                "titles": [],
            })));
        }
        if is_outline_in_flight(&target.id) {
            return Ok(PreparedSlowInsight::Immediate(json!({
                "action": "outlineTitles",
                "handle": target.handle,
                "titles": [],
            })));
        }
        if let Some(&failed_at) = self.summary_failed_at.get(&target.id)
            && ctx.now_ms.saturating_sub(failed_at) < SUMMARY_RETRY_MS
        {
            return Ok(PreparedSlowInsight::Immediate(json!({
                "action": "outlineTitles",
                "handle": target.handle,
                "titles": [],
            })));
        }

        let (rows, session_model) = match open_threads_readonly(ctx.profile)? {
            None => (Vec::new(), None),
            Some(conn) => {
                let schema = inspect_schema(&conn)?;
                read_outline(&conn, schema, &target.id, record)?
            }
        };

        let mut pos_anchors = HashMap::new();
        let mut untitled: Vec<(u64, String)> = Vec::new();
        for row in &rows {
            if let Ok(eid) = parse_entry_id(&row.entry_id) {
                let anchor = self.remember_anchor(&target.id, eid);
                self.remember_outline_pos(&target.id, row.pos, &anchor);
                pos_anchors.insert(row.pos, anchor);
            }
            if row.title.is_none() && !row.body.trim().is_empty() {
                let redacted = safe_block(&row.body, SUMMARY_CHARS).0;
                if !redacted.trim().is_empty() {
                    untitled.push((row.pos, redacted));
                }
            }
        }
        if untitled.is_empty() {
            return Ok(PreparedSlowInsight::Immediate(json!({
                "action": "outlineTitles",
                "handle": target.handle,
                "titles": [],
            })));
        }

        let untitled_refs: Vec<(u64, &str)> =
            untitled.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let (asked, prompt) = summary_prompt(&untitled_refs);
        let agent_id = record.map(|r| r.agent_id.as_str());
        let model = session_model
            .as_deref()
            .or_else(|| record.and_then(|r| r.model_override.as_deref()));

        let plan = prepare_light_plan(
            ctx.profile,
            ctx.registered_settings,
            ctx.raw_settings,
            agent_id,
            model,
            record.and_then(|r| r.provider.as_ref()),
            false,
            &prompt,
        )?;
        if plan.candidates.is_empty() {
            self.summary_failed_at.insert(target.id.clone(), ctx.now_ms);
            return Ok(PreparedSlowInsight::Immediate(json!({
                "action": "outlineTitles",
                "handle": target.handle,
                "titles": [],
            })));
        }

        Ok(PreparedSlowInsight::Run {
            meta: SlowInsightMeta {
                session_id: target.id,
                handle: target.handle,
                requested_handle: handle,
                had_catalog_record,
                kind: SlowInsightMetaKind::OutlineTitles { pos_anchors },
            },
            work: SlowInsightWork {
                kind: SlowInsightWorkKind::OutlineTitles {
                    plan,
                    asked,
                    prompt,
                },
            },
        })
    }

    fn handle_outline_titles(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
    ) -> Result<Value, &'static str> {
        match self.prepare_outline_titles(ctx, catalog, handle.map(str::to_owned), &|_| false)? {
            PreparedSlowInsight::Immediate(reply) => Ok(reply),
            PreparedSlowInsight::Run { meta, work } => {
                let SlowInsightMetaKind::OutlineTitles { pos_anchors } = meta.kind else {
                    return Err("request_failed");
                };
                let SlowInsightOutput::OutlineTitles(res) = work.run_sync() else {
                    return Err("request_failed");
                };
                Ok(self.commit_outline_titles(
                    ctx.profile,
                    &meta.session_id,
                    &meta.handle,
                    &pos_anchors,
                    res,
                    ctx.now_ms,
                ))
            }
            PreparedSlowInsight::JoinThought { .. } => Err("request_failed"),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_translate_thought(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<String>,
        entry_id: Option<&str>,
        anchor: Option<&str>,
        provided_text: Option<&str>,
        requested_language: Option<&str>,
        auto: bool,
        is_thought_in_flight: &dyn Fn(&str) -> bool,
    ) -> Result<PreparedSlowInsight, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle.as_deref(), false)?;
        let (resolved_id, resolved_anchor) =
            self.resolve_entry_id(ctx.profile, &target.id, entry_id, anchor)?;
        let record = catalog.sessions.get(&target.id);
        let had_catalog_record = record.is_some();
        let is_live = (ctx.is_live_session)(&target.id);

        let mut stored_session_model: Option<String> = None;
        let text = match provided_text {
            Some(t) => t.to_owned(),
            None => {
                let conn = open_threads_readonly(ctx.profile)?.ok_or("not_found")?;
                let schema = inspect_schema(&conn)?;
                stored_session_model = read_session_model(&conn, &target.id, record)?;
                let entry = read_entry(&conn, schema, &target.id, record, &resolved_id, is_live)?
                    .ok_or("not_found")?;
                let obj = entry.as_object().ok_or("invalid_entry")?;
                if obj.get("kind").and_then(Value::as_str) != Some("thought") {
                    return Err("invalid_entry");
                }
                let md = obj
                    .get("markdown")
                    .and_then(Value::as_str)
                    .ok_or("invalid_entry")?;
                if md.encode_utf16().count() > THOUGHT_TRANSLATE_MAX_CHARS {
                    return Err("text_too_long");
                }
                if md.trim().is_empty() {
                    return Err("empty_text");
                }
                md.to_owned()
            }
        };

        let language = requested_language.unwrap_or(ctx.locale).to_owned();
        let cache_key = format!("{}\0{}\0{}\0{}", target.id, resolved_id, language, text);
        if let Some(cached) = self.thought_cache.get(&cache_key) {
            return Ok(PreparedSlowInsight::Immediate(json!({
                "action": "translateThought",
                "handle": target.handle,
                "entryId": resolved_id,
                "anchor": resolved_anchor,
                "language": language,
                "translation": cached.translation,
                "agent": cached.agent,
                "model": cached.model,
                "fallbackFrom": cached.fallback_from,
                "cached": true,
            })));
        }

        if is_thought_in_flight(&cache_key) {
            return Ok(PreparedSlowInsight::JoinThought {
                session_id: target.id,
                handle: target.handle,
                requested_handle: handle,
                cache_key,
                auto,
            });
        }

        if auto && let Some(&err) = self.thought_auto_failed.get(&cache_key) {
            return Err(err);
        }

        let redacted_text = safe_block(&text, THOUGHT_TRANSLATE_MAX_CHARS).0;
        if redacted_text.trim().is_empty() {
            return Err("empty_text");
        }
        let prompt = thought_translation_prompt(&redacted_text, &language);

        if stored_session_model.is_none()
            && record.and_then(|r| r.model_override.as_deref()).is_none()
            && let Some(conn) = open_threads_readonly(ctx.profile)?
        {
            stored_session_model = read_session_model(&conn, &target.id, record)?;
        }

        let agent_id = record.map(|r| r.agent_id.as_str());
        let model = stored_session_model
            .as_deref()
            .or_else(|| record.and_then(|r| r.model_override.as_deref()));
        let plan = prepare_light_plan(
            ctx.profile,
            ctx.registered_settings,
            ctx.raw_settings,
            agent_id,
            model,
            record.and_then(|r| r.provider.as_ref()),
            true,
            &prompt,
        )?;
        if plan.candidates.is_empty() {
            let err = plan.unavailable_error;
            if auto {
                self.thought_auto_failed
                    .insert_bounded(cache_key, err, MAX_THOUGHT_CACHE);
            }
            return Err(err);
        }

        Ok(PreparedSlowInsight::Run {
            meta: SlowInsightMeta {
                session_id: target.id,
                handle: target.handle,
                requested_handle: handle,
                had_catalog_record,
                kind: SlowInsightMetaKind::TranslateThought {
                    cache_key,
                    entry_id: resolved_id,
                    anchor: resolved_anchor,
                    language,
                    auto,
                },
            },
            work: SlowInsightWork {
                kind: SlowInsightWorkKind::TranslateThought { plan, prompt },
            },
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_translate_thought(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
        entry_id: Option<&str>,
        anchor: Option<&str>,
        provided_text: Option<&str>,
        requested_language: Option<&str>,
        auto: bool,
    ) -> Result<Value, &'static str> {
        match self.prepare_translate_thought(
            ctx,
            catalog,
            handle.map(str::to_owned),
            entry_id,
            anchor,
            provided_text,
            requested_language,
            auto,
            &|_| false,
        )? {
            PreparedSlowInsight::Immediate(reply) => Ok(reply),
            PreparedSlowInsight::Run { meta, work } => {
                let SlowInsightMetaKind::TranslateThought {
                    cache_key,
                    entry_id,
                    anchor,
                    language,
                    auto,
                } = meta.kind
                else {
                    return Err("request_failed");
                };
                let SlowInsightOutput::TranslateThought(res) = work.run_sync() else {
                    return Err("request_failed");
                };
                let outcome = self.commit_translate_thought(&cache_key, auto, res)?;
                Ok(Self::format_translate_thought_reply(
                    &meta.handle,
                    &entry_id,
                    &anchor,
                    &language,
                    &outcome,
                    false,
                ))
            }
            PreparedSlowInsight::JoinThought { .. } => Err("request_failed"),
        }
    }

    fn handle_usages(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handles: Option<&[String]>,
    ) -> Result<Value, &'static str> {
        let mut targets = Vec::new();
        if let Some(list) = handles
            && !list.is_empty()
        {
            for h in list {
                targets.push(self.resolve_target(ctx, catalog, Some(h), true)?);
            }
        } else {
            targets.push(self.resolve_target(ctx, catalog, None, true)?);
        }

        let session_ids: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
        let raw_by_id = match open_threads_readonly(ctx.profile)? {
            None => HashMap::new(),
            Some(conn) => {
                let schema = inspect_schema(&conn)?;
                read_usages(&conn, schema, &session_ids)?
            }
        };

        let mut projected_pairs = Vec::with_capacity(targets.len());
        let mut wire_items = Vec::with_capacity(targets.len());
        for target in &targets {
            let usage = project_session_usage_row(raw_by_id.get(&target.id));
            wire_items.push(json!({
                "handle": target.handle,
                "usage": usage.as_ref().map(|u| u.to_json()),
            }));
            projected_pairs.push((target.handle.clone(), usage));
        }
        let rollup = rollup_wire_usages(&projected_pairs);

        Ok(json!({
            "action": "usages",
            "items": wire_items,
            "rollup": rollup,
        }))
    }

    fn handle_context_estimates(
        &mut self,
        ctx: &InsightsContext<'_>,
        catalog: &SessionCatalog,
        handle: Option<&str>,
    ) -> Result<Value, &'static str> {
        let target = self.resolve_target(ctx, catalog, handle, false)?;
        let record = catalog.sessions.get(&target.id);
        let is_live = (ctx.is_live_session)(&target.id);
        let estimates = estimate_context(ctx.profile, ctx.raw_settings, record, is_live);

        Ok(json!({
            "action": "contextEstimates",
            "handle": target.handle,
            "estimates": estimates,
        }))
    }
}

struct ResolvedSession {
    id: String,
    handle: String,
}

enum ParsedRequest {
    PageWindow {
        handle: Option<String>,
        before: Option<u64>,
        from: Option<u64>,
        entry_id: Option<String>,
        anchor: Option<String>,
        align_turn: Option<bool>,
    },
    Entry {
        handle: Option<String>,
        entry_id: Option<String>,
        anchor: Option<String>,
    },
    ModelRequestsOverview {
        handle: Option<String>,
    },
    Outputs {
        handle: Option<String>,
    },
    Outline {
        handle: Option<String>,
    },
    OutlineTitles {
        handle: Option<String>,
    },
    TranslateThought {
        handle: Option<String>,
        entry_id: Option<String>,
        anchor: Option<String>,
        text: Option<String>,
        language: Option<String>,
        auto: bool,
    },
    Usages {
        handles: Option<Vec<String>>,
    },
    ContextEstimates {
        handle: Option<String>,
    },
}

fn assert_allowed_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), &'static str> {
    for key in obj.keys() {
        if key != "action" && !allowed.contains(&key.as_str()) {
            return Err("unexpected_field");
        }
    }
    Ok(())
}

fn parse_optional_handle(obj: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    match obj.get("handle") {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(parse_handle(s)?.to_owned())),
        Some(_) => Err("invalid_request"),
    }
}

fn parse_optional_entry_id(obj: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    match obj.get("entryId") {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(parse_entry_id(s)?.to_owned())),
        Some(_) => Err("invalid_entry"),
    }
}

fn parse_optional_anchor(obj: &Map<String, Value>) -> Result<Option<String>, &'static str> {
    match obj.get("anchor") {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(parse_anchor(s)?.to_owned())),
        Some(_) => Err("invalid_entry"),
    }
}

fn parse_optional_nonneg_u64(
    obj: &Map<String, Value>,
    key: &str,
) -> Result<Option<u64>, &'static str> {
    match obj.get(key) {
        None => Ok(None),
        Some(v) => json_safe_nonneg_i64(v)
            .map(|n| Some(n as u64))
            .ok_or("invalid_request"),
    }
}

fn parse_optional_bool(obj: &Map<String, Value>, key: &str) -> Result<Option<bool>, &'static str> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err("invalid_request"),
    }
}

fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "pageWindow" => {
            assert_allowed_keys(
                obj,
                &[
                    "handle",
                    "before",
                    "from",
                    "entryId",
                    "anchor",
                    "alignTurn",
                    "latest",
                ],
            )?;
            let handle = parse_optional_handle(obj)?;
            let latest = parse_optional_bool(obj, "latest")?;
            let align_turn = parse_optional_bool(obj, "alignTurn")?;
            let entry_id = parse_optional_entry_id(obj)?;
            let anchor = parse_optional_anchor(obj)?;
            let from = parse_optional_nonneg_u64(obj, "from")?;
            let before = parse_optional_nonneg_u64(obj, "before")?;

            if before.is_none() {
                if latest != Some(true) || from.is_some() || entry_id.is_some() || anchor.is_some()
                {
                    return Err("invalid_request");
                }
                return Ok(ParsedRequest::PageWindow {
                    handle,
                    before: None,
                    from: None,
                    entry_id: None,
                    anchor: None,
                    align_turn: None,
                });
            }
            if from.is_none() && entry_id.is_none() && anchor.is_none() {
                return Err("invalid_request");
            }
            Ok(ParsedRequest::PageWindow {
                handle,
                before,
                from,
                entry_id,
                anchor,
                align_turn,
            })
        }
        "entry" => {
            assert_allowed_keys(obj, &["handle", "entryId", "anchor"])?;
            let handle = parse_optional_handle(obj)?;
            let entry_id = parse_optional_entry_id(obj)?;
            let anchor = parse_optional_anchor(obj)?;
            if entry_id.is_none() && anchor.is_none() {
                return Err("invalid_entry");
            }
            Ok(ParsedRequest::Entry {
                handle,
                entry_id,
                anchor,
            })
        }
        "modelRequestsOverview" => {
            assert_allowed_keys(obj, &["handle"])?;
            Ok(ParsedRequest::ModelRequestsOverview {
                handle: parse_optional_handle(obj)?,
            })
        }
        "outputs" => {
            assert_allowed_keys(obj, &["handle"])?;
            Ok(ParsedRequest::Outputs {
                handle: parse_optional_handle(obj)?,
            })
        }
        "outline" => {
            assert_allowed_keys(obj, &["handle"])?;
            Ok(ParsedRequest::Outline {
                handle: parse_optional_handle(obj)?,
            })
        }
        "outlineTitles" => {
            assert_allowed_keys(obj, &["handle"])?;
            Ok(ParsedRequest::OutlineTitles {
                handle: parse_optional_handle(obj)?,
            })
        }
        "translateThought" => {
            assert_allowed_keys(
                obj,
                &["handle", "entryId", "anchor", "text", "language", "auto"],
            )?;
            let handle = parse_optional_handle(obj)?;
            let entry_id = parse_optional_entry_id(obj)?;
            let anchor = parse_optional_anchor(obj)?;
            if entry_id.is_none() && anchor.is_none() {
                return Err("invalid_entry");
            }
            let text = match obj.get("text") {
                None => None,
                Some(Value::String(s)) => {
                    if s.encode_utf16().count() > THOUGHT_TRANSLATE_MAX_CHARS {
                        return Err("text_too_long");
                    }
                    if s.trim().is_empty() {
                        return Err("empty_text");
                    }
                    Some(s.clone())
                }
                Some(_) => return Err("invalid_request"),
            };
            let language = match obj.get("language") {
                None => None,
                Some(Value::String(s)) => Some(parse_language(s)?.to_owned()),
                Some(_) => return Err("invalid_request"),
            };
            let auto = parse_optional_bool(obj, "auto")?.unwrap_or(false);
            Ok(ParsedRequest::TranslateThought {
                handle,
                entry_id,
                anchor,
                text,
                language,
                auto,
            })
        }
        "usages" => {
            assert_allowed_keys(obj, &["handles"])?;
            let handles = match obj.get("handles") {
                None => None,
                Some(Value::Array(arr)) => {
                    if arr.len() > MAX_USAGES_HANDLES {
                        return Err("invalid_request");
                    }
                    let mut seen = HashSet::new();
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        let raw = item.as_str().ok_or("invalid_request")?;
                        let h = parse_handle(raw)?;
                        if seen.insert(h.to_owned()) {
                            out.push(h.to_owned());
                        }
                    }
                    Some(out)
                }
                Some(_) => return Err("invalid_request"),
            };
            Ok(ParsedRequest::Usages { handles })
        }
        "contextEstimates" => {
            assert_allowed_keys(obj, &["handle"])?;
            Ok(ParsedRequest::ContextEstimates {
                handle: parse_optional_handle(obj)?,
            })
        }
        _ => Err("invalid_request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{Connection, params};
    use std::fs;

    fn seed_profile() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir_all(&state).unwrap();
        fs::write(
            state.join("sessions.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "sessions": [
                    {
                        "id": "s-1",
                        "agentId": "codex",
                        "acpSessionId": "01960000-0000-7000-8000-000000000001",
                        "projectPath": dir.path().to_string_lossy(),
                        "origin": "user",
                        "dismissedReferences": ["https://github.com/org/repo/pull/99"]
                    },
                    {
                        "id": "s-arch",
                        "agentId": "codex",
                        "acpSessionId": "01960000-0000-7000-8000-000000000002",
                        "projectPath": dir.path().to_string_lossy(),
                        "origin": "user",
                        "archivedAt": 1700000000000u64
                    },
                    {
                        "id": "s-fake",
                        "agentId": "fake",
                        "acpSessionId": "fake-acp",
                        "projectPath": dir.path().to_string_lossy(),
                        "origin": "user"
                    },
                    {
                        "id": "s-oc",
                        "agentId": "opencode",
                        "acpSessionId": "oc-1",
                        "projectPath": dir.path().to_string_lossy(),
                        "origin": "user"
                    }
                ]
            }))
            .unwrap(),
        )
        .unwrap();

        crate::desktop::threads::create_if_missing(dir.path()).unwrap();
        let db = Connection::open(state.join("threads.db")).unwrap();

        let s1_json = json!({
            "id": "s-1",
            "usage": {
                "used": 1200,
                "size": 200000,
                "cost": { "amount": 0.12, "currency": "usd", "source": "reported" },
                "tokens": { "total": 1200, "input": 700, "output": 300, "thought": 50, "cacheRead": 100, "cacheWrite": 100 }
            }
        });
        db.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["s-1", "codex", "01960000-0000-7000-8000-000000000001", s1_json.to_string(), 7, 1000],
        )
        .unwrap();

        let entries = [
            (
                0i64,
                0i64,
                "u-1",
                "user",
                json!({
                    "kind": "user",
                    "id": "u-1",
                    "at": 100,
                    "content": [{ "type": "text", "text": "<kettu-bot-context>hidden</kettu-bot-context>\nInspect token sk-abcdef1234567890abcd\nSecond line" }]
                }),
            ),
            (
                1,
                0,
                "th-1",
                "thought",
                json!({
                    "kind": "thought",
                    "id": "th-1",
                    "markdown": "Checking Bearer supersecrettoken123456",
                    "streaming": true,
                    "durationMs": 420
                }),
            ),
            (
                2,
                0,
                "tool-1",
                "tool",
                json!({
                    "kind": "tool",
                    "id": "tool-1",
                    "title": "Edit file",
                    "toolKind": "edit",
                    "status": "completed",
                    "description": "Updated main.rs",
                    "rawInput": "{\"api_key\":\"sk-1234567890abcdefghij\"}",
                    "content": [
                        { "type": "diff", "path": "src/main.rs", "oldText": "a", "newText": "b" }
                    ],
                    "locations": [{ "path": "src/main.rs", "line": 12 }]
                }),
            ),
            (
                3,
                0,
                "plan-1",
                "plan",
                json!({
                    "kind": "plan",
                    "id": "plan-1",
                    "items": [
                        { "content": "Ship code", "priority": "high", "status": "completed" },
                        { "content": "Verify", "priority": "medium", "status": "pending" }
                    ]
                }),
            ),
            (
                4,
                0,
                "art-1",
                "artifact",
                json!({
                    "kind": "artifact",
                    "id": "art-1",
                    "artifactId": "a-spec",
                    "title": "Design Spec",
                    "action": "create"
                }),
            ),
            (
                5,
                0,
                "a-1",
                "agent",
                json!({
                    "kind": "agent",
                    "id": "a-1",
                    "at": 200,
                    "streaming": false,
                    "markdown": "Opened https://github.com/org/repo/pull/42 and dismissed https://github.com/org/repo/pull/99"
                }),
            ),
            (
                6,
                0,
                "te-1",
                "turn_end",
                json!({
                    "kind": "turn_end",
                    "id": "te-1",
                    "durationMs": 2500
                }),
            ),
        ];
        for (pos, turn, eid, kind, val) in entries {
            db.execute(
                "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params!["s-1", pos, turn, eid, kind, val.to_string()],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO outline_titles (session_id, pos, title) VALUES (?1, ?2, ?3)",
            params![
                "s-1",
                0,
                "<kettu-guide>ignore</kettu-guide>\nInspect secret token"
            ],
        )
        .unwrap();

        // OpenCode session with zero-placeholder reported cost and turn_end estimate fallback.
        let oc_json = json!({
            "id": "s-oc",
            "usage": {
                "used": 400,
                "size": 100000,
                "cost": { "amount": 0, "currency": "USD" },
                "tokens": { "total": 400, "input": 300, "output": 100 }
            }
        });
        db.execute(
            "INSERT INTO threads (session_id, agent_id, acp_session_id, session_json, next_pos, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params!["s-oc", "opencode", "oc-1", oc_json.to_string(), 1, 1001],
        )
        .unwrap();
        db.execute(
            "INSERT INTO entries (session_id, pos, turn, entry_id, kind, json) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                "s-oc",
                0,
                0,
                "te-oc",
                "turn_end",
                json!({ "kind": "turn_end", "id": "te-oc", "usage": { "costUsd": 0.05, "partialCost": true } }).to_string()
            ],
        )
        .unwrap();

        dir
    }

    fn make_ctx<'a>(
        profile: &'a Path,
        raw: &'a Value,
        active: &'a [(String, String)],
        archived_lookup: &'a dyn Fn(&str) -> Option<&'a str>,
        is_live: &'a dyn Fn(&str) -> bool,
    ) -> InsightsContext<'a> {
        InsightsContext {
            profile,
            raw_settings: raw,
            registered_settings: raw,
            locale: "en",
            row_id: 0,
            bound_session: Some("s-1"),
            active_sessions: active,
            archived_lookup,
            is_live_session: is_live,
            now_ms: 1_700_000_100_000,
        }
    }

    #[test]
    fn page_window_entry_outline_outputs_usages_and_redaction() {
        let dir = seed_profile();
        let raw = json!({});
        let active = vec![
            ("s-1".to_owned(), "h-1".to_owned()),
            ("s-fake".to_owned(), "h-fake".to_owned()),
            ("s-oc".to_owned(), "h-oc".to_owned()),
        ];
        let archived = |h: &str| (h == "h-arch").then_some("s-arch");
        let not_live = |_: &str| false;
        let ctx = make_ctx(dir.path(), &raw, &active, &archived, &not_live);
        let mut state = InsightsState::default();

        // 1. pageWindow latest redacts secrets, strips bot context, settles idle streaming thoughts.
        let win = state
            .handle(
                &ctx,
                &json!({ "action": "pageWindow", "handle": "h-1", "latest": true }),
            )
            .unwrap();
        assert_eq!(win["action"], "pageWindow");
        assert_eq!(win["handle"], "h-1");
        let entries = win["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 7);
        assert!(entries[0]["text"].as_str().unwrap().contains("<redacted>"));
        assert!(!entries[0]["text"].as_str().unwrap().contains("sk-abcdef"));
        assert!(
            !entries[0]["text"]
                .as_str()
                .unwrap()
                .contains("<kettu-bot-context>")
        );
        assert_eq!(entries[1]["kind"], "thought");
        assert_eq!(entries[1]["translatable"], true);
        assert!(entries[1]["text"].as_str().unwrap().contains("<redacted>"));
        assert_eq!(entries[3]["text"], "1/2");

        // 2. entry lookup by opaque anchor + conflict detection when entryId & anchor disagree.
        let tool_anchor = entries[2]["anchor"].as_str().unwrap().to_owned();
        let full = state
            .handle(
                &ctx,
                &json!({ "action": "entry", "handle": "h-1", "anchor": tool_anchor }),
            )
            .unwrap();
        assert_eq!(full["entry"]["entryId"], "tool-1");
        assert!(
            !full["entry"]["rawInput"]
                .as_str()
                .unwrap()
                .contains("sk-123456")
        );
        assert_eq!(full["entry"]["locations"][0]["path"], "src/main.rs");
        assert_eq!(full["entry"]["locations"][0]["line"], 12);
        assert_eq!(
            state.handle(
                &ctx,
                &json!({ "action": "entry", "handle": "h-1", "entryId": "u-1", "anchor": tool_anchor })
            ),
            Err("conflict")
        );

        // 3. outline strips preamble from stored title and computes firstLine + body.
        let outline = state
            .handle(&ctx, &json!({ "action": "outline", "handle": "h-1" }))
            .unwrap();
        assert_eq!(outline["entries"].as_array().unwrap().len(), 1);
        assert_eq!(outline["entries"][0]["title"], "Inspect secret token");
        assert!(
            outline["entries"][0]["body"]
                .as_str()
                .unwrap()
                .contains("Second line")
        );

        // 4. outputs filters dismissed GitHub PRs and returns artifacts, reply, turnMs, plan.
        let outputs = state
            .handle(&ctx, &json!({ "action": "outputs", "handle": "h-1" }))
            .unwrap();
        assert_eq!(outputs["outputs"]["artifacts"][0]["id"], "a-spec");
        assert_eq!(
            outputs["outputs"]["references"],
            json!(["https://github.com/org/repo/pull/42"])
        );
        assert_eq!(outputs["outputs"]["turnMs"], 2500);
        assert_eq!(outputs["outputs"]["plan"].as_array().unwrap().len(), 2);

        // 5. usages strips OpenCode zero-placeholder cost, uses turn_end estimate, and rolls up family.
        let usages = state
            .handle(
                &ctx,
                &json!({ "action": "usages", "handles": ["h-1", "h-oc"] }),
            )
            .unwrap();
        assert_eq!(usages["items"][0]["usage"]["cost"]["source"], "reported");
        assert_eq!(usages["items"][1]["usage"]["cost"]["source"], "estimated");
        assert_eq!(usages["items"][1]["usage"]["cost"]["partial"], true);
        assert_eq!(usages["rollup"]["memberCount"], 2);
        assert_eq!(usages["rollup"]["totalTokens"], 1600);
        assert_eq!(usages["rollup"]["inputTokens"], 1200); // 700 + 100 + 100 + 300
        assert_eq!(usages["rollup"]["costPartial"], true);
        assert_eq!(usages["rollup"]["costs"][0]["amount"], 0.17);
        assert_eq!(usages["rollup"]["costs"][0]["estimated"], true);

        // 6. contextEstimates returns null for idle sessions, rejects archived/fake sessions.
        let est = state
            .handle(
                &ctx,
                &json!({ "action": "contextEstimates", "handle": "h-1" }),
            )
            .unwrap();
        assert_eq!(est["estimates"], Value::Null);
        assert_eq!(
            state.handle(
                &ctx,
                &json!({ "action": "contextEstimates", "handle": "h-arch" })
            ),
            Err("session_closed")
        );
        assert_eq!(
            state.handle(&ctx, &json!({ "action": "outline", "handle": "h-fake" })),
            Err("operation_restricted")
        );
        assert_eq!(
            state.handle(&ctx, &json!({ "action": "outline", "handle": "h-missing" })),
            Err("not_found")
        );

        // 7. Validation checks.
        assert_eq!(
            state.handle(&ctx, &json!({ "action": "outline", "extra": 1 })),
            Err("unexpected_field")
        );
        assert_eq!(
            state.handle(&ctx, &json!({ "action": "pageWindow" })),
            Err("invalid_request")
        );
        assert_eq!(
            state.handle(&ctx, &json!({ "action": "entry", "anchor": "not-hex" })),
            Err("invalid_entry")
        );
        // 8. pageWindow with before + from/anchor & state invalidation.
        let mid = state
            .handle(
                &ctx,
                &json!({
                    "action": "pageWindow",
                    "handle": "h-1",
                    "before": 5,
                    "from": 1,
                    "alignTurn": false
                }),
            )
            .unwrap();
        assert_eq!(mid["entries"].as_array().unwrap().len(), 4);
        assert_eq!(mid["older"], 1);
        assert_eq!(mid["newer"], Value::Null);

        let stale = state.mark_stale("s-1", true, true).unwrap();
        assert_eq!(stale["event"], "stale");
        assert_eq!(stale["handle"], "h-1");
        let cleared = state.clear_session("s-1").unwrap();
        assert_eq!(cleared, json!({ "event": "cleared", "handle": "h-1" }));
        assert!(state.clear_session("s-1").is_none());
    }

    #[test]
    fn live_codex_context_estimates_reads_local_skills() {
        let dir = seed_profile();
        let skill_dir = dir.path().join(".agents").join("skills").join("review");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: review\ndescription: Review diffs carefully\n---\nBody\n",
        )
        .unwrap();
        let raw = json!({});
        let active = vec![("s-1".to_owned(), "h-1".to_owned())];
        let archived = |_: &str| None;
        let is_live = |sid: &str| sid == "s-1";
        let ctx = make_ctx(dir.path(), &raw, &active, &archived, &is_live);
        let mut state = InsightsState::default();

        let reply = state
            .handle(
                &ctx,
                &json!({ "action": "contextEstimates", "handle": "h-1" }),
            )
            .unwrap();
        let skills = reply["estimates"]["skills"].as_array().unwrap();
        assert!(
            skills
                .iter()
                .any(|s| s["name"] == "review" && s["tokens"].as_u64().unwrap() > 0)
        );
    }

    #[test]
    fn model_requests_parsers_and_light_parsers() {
        let dir = tempfile::tempdir().unwrap();
        let claude_log = dir.path().join("claude.jsonl");
        fs::write(
            &claude_log,
            concat!(
                "{\"type\":\"api-request\",\"timestamp\":\"2026-01-01T00:00:00Z\"}\n",
                "{\"type\":\"cost-state\",\"totalCostUSD\":0.25}\n",
                "{\"type\":\"api-request-shape\",\"timestamp\":\"2026-01-01T00:00:01Z\",\"shape\":{\"system\":[{\"text\":\"System prompt\"}],\"tools\":[{\"name\":\"Read\"},{\"name\":\"mcp__kettu__memory\"}]}}\n",
                "{\"type\":\"assistant\",\"message\":{\"id\":\"m1\",\"model\":\"claude-sonnet\",\"usage\":{\"input_tokens\":100,\"cache_read_input_tokens\":50,\"output_tokens\":25}}}\n"
            ),
        )
        .unwrap();
        let claude_raw = model_requests::summarize_claude_for_test(&claude_log, false).unwrap();
        let claude_wire = project_overview(Some(&claude_raw)).unwrap().unwrap();
        assert_eq!(claude_wire["source"], "claude");
        assert_eq!(claude_wire["requests"], 1);
        assert_eq!(claude_wire["costUsd"], 0.25);
        assert_eq!(claude_wire["tokens"]["input"], 100);
        assert_eq!(claude_wire["system"]["toolCount"], 2);

        let codex_log = dir.path().join("rollout.jsonl");
        fs::write(
            &codex_log,
            concat!(
                "{\"type\":\"session_meta\",\"payload\":{\"base_instructions\":{\"text\":\"Base inst\"}}}\n",
                "{\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"t1\"}}\n",
                "{\"type\":\"token_usage_record\",\"payload\":{\"thread_token_usage\":{\"input_tokens\":500,\"cached_input_tokens\":200,\"output_tokens\":80}}}\n"
            ),
        )
        .unwrap();
        let codex_raw = model_requests::summarize_codex_for_test(&codex_log).unwrap();
        let codex_wire = project_overview(Some(&codex_raw)).unwrap().unwrap();
        assert_eq!(codex_wire["source"], "codex");
        assert_eq!(codex_wire["requests"], 1);
        assert_eq!(codex_wire["tokens"]["input"], 300);
        assert_eq!(codex_wire["tokens"]["cacheRead"], 200);
        assert_eq!(codex_wire["turnCount"], 1);

        let asked: HashSet<u64> = [0, 3].into_iter().collect();
        let parsed = light::parse_titles(
            "```json\n{\"0\":\"Fix parser\",\"3\":\"Add tests\",\"99\":\"Ignore\"}\n```",
            &asked,
        )
        .unwrap();
        assert_eq!(
            parsed,
            vec![(0, "Fix parser".to_owned()), (3, "Add tests".to_owned())]
        );
        assert_eq!(
            light::clean_thought_translation("preamble\n<translation>\n检查缓存\n</translation>"),
            Some("检查缓存".to_owned())
        );
    }

    #[test]
    fn slow_insight_prepare_commit_dedup_cooldown_and_catalog_verification() {
        let dir = seed_profile();
        let raw = json!({});
        let active = vec![
            ("s-1".to_owned(), "h-1".to_owned()),
            ("s-fake".to_owned(), "h-fake".to_owned()),
        ];
        let archived = |h: &str| (h == "h-arch").then_some("s-arch");
        let not_live = |_: &str| false;
        let ctx = make_ctx(dir.path(), &raw, &active, &archived, &not_live);
        let mut state = InsightsState::default();

        // Only outlineTitles and translateThought are slow actions.
        assert!(InsightsState::is_slow_action(
            &json!({ "action": "outlineTitles" })
        ));
        assert!(InsightsState::is_slow_action(
            &json!({ "action": "translateThought" })
        ));
        assert!(!InsightsState::is_slow_action(
            &json!({ "action": "outline" })
        ));
        assert!(!InsightsState::is_slow_action(
            &json!({ "action": "outputs" })
        ));
        assert!(!InsightsState::is_slow_action(
            &json!({ "action": "pageWindow" })
        ));

        // Archived and fake sessions are rejected during prepare_slow before spawning.
        assert_eq!(
            state
                .prepare_slow(
                    &ctx,
                    &json!({ "action": "outlineTitles", "handle": "h-arch" }),
                    &|_| false,
                    &|_| false,
                )
                .err(),
            Some("session_closed")
        );
        assert_eq!(
            state
                .prepare_slow(
                    &ctx,
                    &json!({ "action": "translateThought", "handle": "h-fake", "entryId": "th-1", "text": "Inspect" }),
                    &|_| false,
                    &|_| false,
                )
                .err(),
            Some("operation_restricted")
        );

        // Already in-flight outlineTitles returns an immediate empty title list (TS contract).
        let in_flight_reply = state
            .prepare_slow(
                &ctx,
                &json!({ "action": "outlineTitles", "handle": "h-1" }),
                &|sid| sid == "s-1",
                &|_| false,
            )
            .unwrap();
        match in_flight_reply {
            PreparedSlowInsight::Immediate(val) => {
                assert_eq!(val["action"], "outlineTitles");
                assert_eq!(val["handle"], "h-1");
                assert_eq!(val["titles"], json!([]));
            }
            _ => panic!("expected immediate empty reply when outlineTitles is already in-flight"),
        }

        // In-flight translateThought joins the existing worker by cache key.
        let expected_key = "s-1\0th-1\0zh-CN\0Check cache carefully";
        let joined = state
            .prepare_slow(
                &ctx,
                &json!({
                    "action": "translateThought",
                    "handle": "h-1",
                    "entryId": "th-1",
                    "text": "Check cache carefully",
                    "language": "zh-CN",
                    "auto": true
                }),
                &|_| false,
                &|key| key == expected_key,
            )
            .unwrap();
        assert!(matches!(
            joined,
            PreparedSlowInsight::JoinThought {
                ref session_id,
                ref cache_key,
                auto: true,
                ..
            } if session_id == "s-1" && cache_key == expected_key
        ));

        // Failed auto translation is memoized for auto=true; manual retry bypasses auto failure.
        assert_eq!(
            state.commit_translate_thought(expected_key, true, Err("request_failed")),
            Err("request_failed")
        );
        assert_eq!(
            state
                .prepare_slow(
                    &ctx,
                    &json!({
                        "action": "translateThought",
                        "handle": "h-1",
                        "entryId": "th-1",
                        "text": "Check cache carefully",
                        "language": "zh-CN",
                        "auto": true
                    }),
                    &|_| false,
                    &|_| false,
                )
                .err(),
            Some("request_failed")
        );

        // Successful commit populates thought_cache so subsequent calls hit immediately with cached=true.
        let outcome = ThoughtTranslationOutcome {
            translation: "仔细检查缓存".to_owned(),
            agent: "Codex".to_owned(),
            model: Some("gpt-5-mini".to_owned()),
            fallback_from: None,
        };
        assert_eq!(
            state.commit_translate_thought(expected_key, false, Ok(outcome)),
            Ok(ThoughtTranslationOutcome {
                translation: "仔细检查缓存".to_owned(),
                agent: "Codex".to_owned(),
                model: Some("gpt-5-mini".to_owned()),
                fallback_from: None,
            })
        );
        let cached = state
            .prepare_slow(
                &ctx,
                &json!({
                    "action": "translateThought",
                    "handle": "h-1",
                    "entryId": "th-1",
                    "text": "Check cache carefully",
                    "language": "zh-CN",
                    "auto": true
                }),
                &|_| false,
                &|_| false,
            )
            .unwrap();
        match cached {
            PreparedSlowInsight::Immediate(val) => {
                assert_eq!(val["action"], "translateThought");
                assert_eq!(val["cached"], true);
                assert_eq!(val["translation"], "仔细检查缓存");
            }
            _ => panic!("expected immediate cache hit after commit_translate_thought"),
        }

        // Outline title commit persists titles to SQLite, and failure enforces 5m cooldown.
        let mut pos_anchors = HashMap::new();
        pos_anchors.insert(0, message_anchor("s-1", "u-1"));
        let committed = state.commit_outline_titles(
            dir.path(),
            "s-1",
            "h-1",
            &pos_anchors,
            Ok(vec![(0, "Check token".to_owned())]),
            ctx.now_ms,
        );
        assert_eq!(committed["titles"][0]["pos"], 0);
        assert_eq!(committed["titles"][0]["title"], "Check token");
        assert_eq!(
            committed["titles"][0]["anchor"],
            message_anchor("s-1", "u-1")
        );

        let failed = state.commit_outline_titles(
            dir.path(),
            "s-1",
            "h-1",
            &pos_anchors,
            Err("request_failed"),
            ctx.now_ms,
        );
        assert_eq!(failed["titles"], json!([]));
        assert!(state.summary_failed_at.contains_key("s-1"));

        // Catalog re-verification catches active, archived, fake, and deleted records.
        assert_eq!(
            InsightsState::verify_session_catalog(dir.path(), "s-1", true),
            Ok(())
        );
        assert_eq!(
            InsightsState::verify_session_catalog(dir.path(), "s-arch", true),
            Err("session_closed")
        );
        assert_eq!(
            InsightsState::verify_session_catalog(dir.path(), "s-fake", true),
            Err("operation_restricted")
        );
        assert_eq!(
            InsightsState::verify_session_catalog(dir.path(), "s-deleted", true),
            Err("conflict")
        );
    }

    #[test]
    fn model_requests_overview_falls_back_to_persisted_thread_stats_only_when_present() {
        let dir = seed_profile();
        let raw = json!({});
        let active = vec![
            ("s-1".to_owned(), "h-1".to_owned()),
            ("s-oc".to_owned(), "h-oc".to_owned()),
            ("s-empty".to_owned(), "h-empty".to_owned()),
        ];
        let archived = |_: &str| None;
        let not_live = |_: &str| false;
        let ctx = make_ctx(dir.path(), &raw, &active, &archived, &not_live);
        let mut state = InsightsState::default();

        // Codex session with no rollout file on disk falls back to persisted threads.db stats.
        let codex_ov = state
            .handle(
                &ctx,
                &json!({ "action": "modelRequestsOverview", "handle": "h-1" }),
            )
            .unwrap();
        assert_eq!(codex_ov["available"], true);
        assert_eq!(codex_ov["overview"]["source"], "codex");
        assert_eq!(codex_ov["overview"]["requests"], 1);
        assert_eq!(codex_ov["overview"]["turnCount"], 1);
        assert_eq!(codex_ov["overview"]["costUsd"], 0.12);
        assert_eq!(codex_ov["overview"]["tokens"]["input"], 700);
        assert_eq!(codex_ov["overview"]["tokens"]["output"], 300);
        assert_eq!(codex_ov["overview"]["tokens"]["reasoning"], 50);

        // OpenCode session uses estimated USD cost from turn_end when reported cost is 0.
        let oc_ov = state
            .handle(
                &ctx,
                &json!({ "action": "modelRequestsOverview", "handle": "h-oc" }),
            )
            .unwrap();
        assert_eq!(oc_ov["available"], true);
        assert_eq!(oc_ov["overview"]["source"], "opencode");
        assert_eq!(oc_ov["overview"]["costUsd"], 0.05);
        assert_eq!(oc_ov["overview"]["turnCount"], 1);

        // Session with no persisted thread rows stays unavailable rather than inventing stats.
        let empty_ov = state
            .handle(
                &ctx,
                &json!({ "action": "modelRequestsOverview", "handle": "h-empty" }),
            )
            .unwrap();
        assert_eq!(empty_ov["available"], false);
        assert_eq!(empty_ov["overview"], Value::Null);
    }

    #[test]
    fn outline_title_commit_redacts_secrets_before_sqlite_persistence() {
        let dir = seed_profile();
        let mut state = InsightsState::default();
        let mut pos_anchors = HashMap::new();
        pos_anchors.insert(0, message_anchor("s-1", "u-1"));

        let reply = state.commit_outline_titles(
            dir.path(),
            "s-1",
            "h-1",
            &pos_anchors,
            Ok(vec![(0, "Rotate sk-abcdef1234567890abcd key".to_owned())]),
            1_700_000_100_000,
        );
        let wire_title = reply["titles"][0]["title"].as_str().unwrap();
        assert!(!wire_title.contains("sk-abcdef"));
        assert!(wire_title.contains("<redacted>"));

        let db = Connection::open(dir.path().join("state").join("threads.db")).unwrap();
        let persisted: String = db
            .query_row(
                "SELECT title FROM outline_titles WHERE session_id = 's-1' AND pos = 0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!persisted.contains("sk-abcdef"));
        assert!(persisted.contains("<redacted>"));
    }

    #[test]
    fn slow_light_analysis_surfaces_explicit_errors_and_prepares_configured_agents() {
        let dir = seed_profile();
        // Remove stored title so outlineTitles has an untitled entry to summarize.
        let db = Connection::open(dir.path().join("state").join("threads.db")).unwrap();
        db.execute("DELETE FROM outline_titles WHERE session_id = 's-1'", [])
            .unwrap();
        drop(db);

        let no_agents = json!({ "version": 1, "agentRegistrationVersion": 1, "agents": {} });
        let active = vec![("s-1".to_owned(), "h-1".to_owned())];
        let archived = |_: &str| None;
        let not_live = |_: &str| false;
        let ctx_empty = make_ctx(dir.path(), &no_agents, &active, &archived, &not_live);
        let mut state = InsightsState::default();

        // No configured agents -> translateThought fails explicitly with agent_unavailable.
        assert_eq!(
            state
                .prepare_slow(
                    &ctx_empty,
                    &json!({
                        "action": "translateThought",
                        "handle": "h-1",
                        "entryId": "th-1",
                        "text": "Checking cache state carefully",
                        "language": "zh-CN",
                        "auto": true
                    }),
                    &|_| false,
                    &|_| false,
                )
                .err(),
            Some("agent_unavailable")
        );

        // No configured agents -> outlineTitles sets 5m cooldown and returns empty titles.
        let empty_titles = state
            .prepare_slow(
                &ctx_empty,
                &json!({ "action": "outlineTitles", "handle": "h-1" }),
                &|_| false,
                &|_| false,
            )
            .unwrap();
        match empty_titles {
            PreparedSlowInsight::Immediate(val) => {
                assert_eq!(val["action"], "outlineTitles");
                assert_eq!(val["titles"], json!([]));
            }
            _ => panic!("expected immediate empty titles when no configured agent exists"),
        }
        assert!(state.summary_failed_at.contains_key("s-1"));
        state.summary_failed_at.clear();

        // Configured Codex binary prepares a real background Run task for both slow actions.
        let ext = if cfg!(windows) { ".exe" } else { "" };
        let codex_bin = dir.path().join("bin").join(format!("codex{ext}"));
        fs::create_dir_all(codex_bin.parent().unwrap()).unwrap();
        fs::write(&codex_bin, "stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&codex_bin).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&codex_bin, perms).unwrap();
        }
        let configured = json!({
            "version": 1,
            "agentRegistrationVersion": 1,
            "agents": {
                "codex": { "enabled": true, "binaryPath": codex_bin.to_string_lossy() }
            }
        });
        let ctx_configured = make_ctx(dir.path(), &configured, &active, &archived, &not_live);

        let prepared_titles = state
            .prepare_slow(
                &ctx_configured,
                &json!({ "action": "outlineTitles", "handle": "h-1" }),
                &|_| false,
                &|_| false,
            )
            .unwrap();
        assert!(matches!(prepared_titles, PreparedSlowInsight::Run { .. }));

        let prepared_thought = state
            .prepare_slow(
                &ctx_configured,
                &json!({
                    "action": "translateThought",
                    "handle": "h-1",
                    "entryId": "th-1",
                    "text": "Checking cache state carefully",
                    "language": "zh-CN"
                }),
                &|_| false,
                &|_| false,
            )
            .unwrap();
        assert!(matches!(prepared_thought, PreparedSlowInsight::Run { .. }));

        // Corrupt agent-providers.json fails closed with request_failed.
        fs::write(
            dir.path().join("state").join("agent-providers.json"),
            b"{corrupt",
        )
        .unwrap();
        assert_eq!(
            state
                .prepare_slow(
                    &ctx_configured,
                    &json!({ "action": "outlineTitles", "handle": "h-1" }),
                    &|_| false,
                    &|_| false,
                )
                .err(),
            Some("request_failed")
        );

        // Corrupt sessions.json fails closed with request_failed.
        fs::write(
            dir.path().join("state").join("sessions.json"),
            serde_json::to_vec(&json!({ "version": 99, "sessions": [] })).unwrap(),
        )
        .unwrap();
        assert_eq!(
            state.handle(
                &ctx_configured,
                &json!({ "action": "outline", "handle": "h-1" }),
            ),
            Err("request_failed")
        );
    }
}
