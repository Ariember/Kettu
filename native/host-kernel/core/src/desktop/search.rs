//! Local `search` desktop service with read-only query paths and profile-owned native FTS5
//! `search-5.db` index creation, delta updates, recovery, and online rebuilds.
//!
//! Mirrors `native/desktop/preview/live-search.ts`, `live-search-session.ts`,
//! `live-admin-archives.ts` (`searchGlobal` / `read`), `src/agent-host/search/index.ts`, and
//! `src/agent-host/search/indexer.ts` for:
//! - Global conversation search (`action: "search"`, both active-only and `includeArchived: true`
//!   when called through stateful [`Search`])
//! - Read-only archive transcript opening & pagination for search-issued ephemeral keys
//!   (`Search::archive_request` for `service: "sessions", action: "archives"`)
//! - Session-scoped history find (`action: "sessionFind"`)
//! - Stored session outline (`action: "sessionOutline"`)
//! - Supported resource projections (`action: "resources"`)
//! - Profile-owned FTS5 `search-5.db` create, incremental reconcile, prioritized single-session
//!   update, corruption/schema recovery, exclusion pruning, and online rebuild
//!
//! Read-only entry points ([`service`], [`Search::service`], [`Search::service_cancellable`])
//! never write to disk without exclusive [`ProfileLock`] ownership and fall back to bounded
//! read-only scanning of differing sessions directly from `threads.db`. Profile-owned entry
//! points ([`Search::service_owned`], [`Search::reconcile_index`], [`Search::reconcile_session`],
//! [`Search::rebuild_index`], [`Search::sync_exclusions`]) require an active `&ProfileLock` and
//! maintain `state/search-5.db` natively without waking Node.js.

mod archives;
mod extract;
mod fallback;
mod global;
mod index;
pub(super) use index::rebuild_owned_profile;
mod redact;

pub(super) fn redact_tool_text(text: &str) -> String {
    redact::redact_log_text(text)
}
mod resources;
mod session;
mod state;

#[cfg(test)]
mod tests;

use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::{Map, Value};

use crate::desktop::profile::ProfileLock;
use crate::search::fold;

pub use archives::ArchiveGrant;
use archives::ArchiveSearchState;
use fold::{long_enough, query_words, trim_js, utf16_len};
pub use index::IndexSyncReport;

const QUERY_UNITS: usize = 200;

enum ParsedRequest {
    GlobalSearch {
        query: String,
        include_archived: bool,
    },
    SessionFind {
        query: String,
    },
    SessionOutline,
    Resources {
        want_tasks: bool,
        want_workflows: bool,
    },
}

fn validate_query(raw: Option<&Value>) -> Result<String, &'static str> {
    let Some(query) = raw.and_then(Value::as_str) else {
        return Err("invalid_request");
    };
    if utf16_len(query) > QUERY_UNITS {
        return Err("text_too_long");
    }
    if query.chars().any(char::is_control) {
        return Err("invalid_request");
    }
    let trimmed = trim_js(query);
    if !long_enough(&query_words(trimmed)) {
        return Err("invalid_request");
    }
    Ok(trimmed.to_owned())
}

fn parse_request(data: &Value) -> Result<ParsedRequest, &'static str> {
    let Some(obj) = data.as_object() else {
        return Err("invalid_request");
    };
    match obj.get("action").and_then(Value::as_str) {
        Some("search") => parse_global_search(obj),
        Some("resources") => parse_resources(obj),
        Some("sessionFind") => parse_session_find(obj),
        Some("sessionOutline") => parse_session_outline(obj),
        _ => Err("unsupported_op"),
    }
}

fn parse_global_search(obj: &Map<String, Value>) -> Result<ParsedRequest, &'static str> {
    if obj
        .keys()
        .any(|k| k != "action" && k != "query" && k != "includeArchived")
    {
        return Err("unexpected_field");
    }
    let include_archived = match obj.get("includeArchived") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("invalid_request"),
    };
    let query = validate_query(obj.get("query"))?;
    Ok(ParsedRequest::GlobalSearch {
        query,
        include_archived,
    })
}

fn parse_resources(obj: &Map<String, Value>) -> Result<ParsedRequest, &'static str> {
    if obj.keys().any(|k| k != "action" && k != "kinds") {
        return Err("unexpected_field");
    }
    let Some(kinds) = obj.get("kinds").and_then(Value::as_array) else {
        return Err("invalid_request");
    };
    if kinds.is_empty() || kinds.len() > 2 {
        return Err("invalid_request");
    }
    let mut want_tasks = false;
    let mut want_workflows = false;
    for raw in kinds {
        match raw.as_str() {
            Some("tasks") => {
                if want_tasks {
                    return Err("invalid_request");
                }
                want_tasks = true;
            }
            Some("workflows") => {
                if want_workflows {
                    return Err("invalid_request");
                }
                want_workflows = true;
            }
            _ => return Err("invalid_request"),
        }
    }
    Ok(ParsedRequest::Resources {
        want_tasks,
        want_workflows,
    })
}

fn parse_session_find(obj: &Map<String, Value>) -> Result<ParsedRequest, &'static str> {
    if obj.keys().any(|k| k != "action" && k != "query") {
        return Err("unexpected_field");
    }
    let query = validate_query(obj.get("query"))?;
    Ok(ParsedRequest::SessionFind { query })
}

fn parse_session_outline(obj: &Map<String, Value>) -> Result<ParsedRequest, &'static str> {
    if obj.keys().any(|k| k != "action") {
        return Err("unexpected_field");
    }
    Ok(ParsedRequest::SessionOutline)
}

/// Stateful local `search` service owning ephemeral, unguessable read-only archive search grants.
///
/// Store one `Search` instance inside the broker's local profile state (alongside `Management`
/// and `Worktrees`), call [`Search::service`] for `"search"` requests, route `"sessions"`
/// requests with `action: "archives"` through [`Search::archive_request`] while
/// [`Search::has_archive_grants`] is true, and call [`Search::invalidate`] after any project or
/// session directory mutation.
#[derive(Debug, Default)]
pub struct Search {
    archives: ArchiveSearchState,
}

impl Search {
    /// Creates an empty local search service with no active archive search grants.
    pub fn new() -> Self {
        Self::default()
    }

    /// Invalidates all ephemeral archive search grants and buffered read-only transcripts.
    pub fn invalidate(&mut self) {
        self.archives.invalidate();
    }

    /// Returns whether this instance currently holds ephemeral read-only grants minted by an
    /// `includeArchived: true` search.
    pub fn has_archive_grants(&self) -> bool {
        self.archives.has_active_grants()
    }

    /// Returns whether `data` targets an active search-issued archive grant or revision rather
    /// than the Settings archived library.
    pub fn owns_archive_request(&self, data: &Value) -> bool {
        self.archives.owns_request(data)
    }

    /// Exports bounded, read-only archive search grants and active pagination cursor for a
    /// Rust -> Node sidecar handoff (`Resume.searchArchives`).
    ///
    /// Returns `None` when no active search grants (or continuable open transcript) exist at
    /// `now_ms`, or if the bounded serialization limit would be exceeded. Exported data never
    /// contains raw transcript messages, credentials, or unredacted titles/snippets.
    pub fn export_archives(&self, now_ms: u64) -> Option<Value> {
        self.archives.export(now_ms)
    }

    /// Resolves a server-issued `(key, revision)` archive search handle to its verified
    /// [`ArchiveGrant`] without accepting client-supplied session IDs.
    pub fn resolve_archive_grant(
        &self,
        key: usize,
        revision: u64,
        now_ms: u64,
    ) -> Result<&ArchiveGrant, &'static str> {
        self.archives.resolve_grant(key, revision, now_ms)
    }

    /// Handles a local desktop `search` service request strictly read-only (including
    /// `includeArchived: true`) without writing to disk or starting Node.js.
    pub fn service(
        &mut self,
        profile: &Path,
        data: &Value,
        session: Option<&str>,
        sessions: &[(String, String)],
        now_ms: u64,
    ) -> Result<Value, &'static str> {
        self.service_cancellable(profile, data, session, sessions, now_ms, None)
    }

    /// Read-only variant of [`Search::service`] that checks cooperative cancellation via `cancel`
    /// and returns `Err("cancelled")` if aborted. Never writes to disk.
    pub fn service_cancellable(
        &mut self,
        profile: &Path,
        data: &Value,
        session: Option<&str>,
        sessions: &[(String, String)],
        now_ms: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        self.dispatch(profile, None, data, session, sessions, now_ms, cancel)
    }

    /// Handles a local desktop `search` service request on a profile exclusively owned by `lock`.
    ///
    /// When `state/search-5.db` is missing, damaged/incompatible, or behind `state/threads.db`:
    /// - `action: "sessionFind"` prioritizes indexing only the bound session first so in-session
    ///   find answers immediately without blocking on unrelated sessions.
    /// - `action: "search"` creates/recovers and reconciles `state/search-5.db` (with FTS5
    ///   trigram indexing and triggers) before querying.
    /// - Already-current indexes, `sessionOutline`, and `resources` remain strictly read-only
    ///   with zero sidecars written.
    pub fn service_owned(
        &mut self,
        lock: &ProfileLock,
        data: &Value,
        session: Option<&str>,
        sessions: &[(String, String)],
        now_ms: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        self.dispatch(
            lock.profile_dir(),
            Some(lock),
            data,
            session,
            sessions,
            now_ms,
            cancel,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        &mut self,
        profile: &Path,
        owned: Option<&ProfileLock>,
        data: &Value,
        session: Option<&str>,
        sessions: &[(String, String)],
        now_ms: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        state::check_cancelled(cancel)?;
        match parse_request(data)? {
            ParsedRequest::GlobalSearch {
                query,
                include_archived,
            } => global::handle_global_search(
                profile,
                owned,
                &query,
                include_archived,
                sessions,
                Some(&mut self.archives),
                now_ms,
                cancel,
            ),
            ParsedRequest::SessionFind { query } => {
                session::handle_session_find(profile, owned, &query, session, sessions, cancel)
            }
            ParsedRequest::SessionOutline => {
                session::handle_session_outline(profile, session, sessions, cancel)
            }
            ParsedRequest::Resources {
                want_tasks,
                want_workflows,
            } => resources::handle_resources(profile, want_tasks, want_workflows, cancel),
        }
    }

    /// Reconciles `state/search-5.db` against `state/threads.db` under exclusive [`ProfileLock`]
    /// ownership: creates or recovers the FTS5 index if missing/damaged, prunes gone/excluded
    /// sessions, indexes stale sessions newest-first in bounded windows, reclaims freed pages,
    /// and checkpoints WAL cleanly.
    pub fn reconcile_index(
        &self,
        lock: &ProfileLock,
        cancel: Option<&AtomicBool>,
    ) -> Result<IndexSyncReport, &'static str> {
        index::reconcile_index(lock, cancel)
    }

    /// Reconciles a single session in `state/search-5.db` under exclusive [`ProfileLock`]
    /// ownership (removing it if deleted or excluded).
    pub fn reconcile_session(
        &self,
        lock: &ProfileLock,
        session_id: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<IndexSyncReport, &'static str> {
        index::reconcile_session(lock, session_id, cancel)
    }

    /// Lossless online rebuild of `state/search-5.db` under exclusive [`ProfileLock`] ownership,
    /// removing obsolete `search-{1..4}.db` files and recreating a fresh incremental-vacuum FTS5
    /// index from `state/threads.db`.
    pub fn rebuild_index(
        &self,
        lock: &ProfileLock,
        cancel: Option<&AtomicBool>,
    ) -> Result<IndexSyncReport, &'static str> {
        index::rebuild_index(lock, cancel)
    }

    /// Purges gone and newly excluded sessions from an existing `state/search-5.db` without
    /// creating a new database when none exists yet.
    pub fn sync_exclusions(&self, lock: &ProfileLock) -> Result<IndexSyncReport, &'static str> {
        index::sync_exclusions(lock)
    }

    /// Handles `service: "sessions", data: { action: "archives", ... }` requests targeting
    /// read-only archive grants minted by [`Search::service`] (`read`, `cancel`, and rejecting
    /// mutating actions on search-issued keys).
    pub fn archive_request(
        &mut self,
        profile: &Path,
        data: &Value,
        now_ms: u64,
    ) -> Result<Value, &'static str> {
        self.archive_request_cancellable(profile, data, now_ms, None)
    }

    /// Cancellable variant of [`Search::archive_request`].
    pub fn archive_request_cancellable(
        &mut self,
        profile: &Path,
        data: &Value,
        now_ms: u64,
        cancel: Option<&AtomicBool>,
    ) -> Result<Value, &'static str> {
        self.archives
            .handle_archive_request(profile, data, now_ms, cancel)
    }
}

/// Stateless local desktop `search` service entry point kept compatible with callers that do
/// not yet own a [`Search`] state instance. Strictly read-only: never creates or modifies any
/// database file on disk.
///
/// Requests with `includeArchived: true` require stateful read-only archive grants so clicked
/// archive hits can be opened safely without exposing raw session IDs; stateless calls fail
/// closed with `Err("operation_restricted")` on `includeArchived: true`.
pub fn service(
    profile: &Path,
    data: &Value,
    session: Option<&str>,
    sessions: &[(String, String)],
) -> Result<Value, &'static str> {
    match parse_request(data)? {
        ParsedRequest::GlobalSearch {
            query,
            include_archived,
        } => global::handle_global_search(
            profile,
            None,
            &query,
            include_archived,
            sessions,
            None,
            0,
            None,
        ),
        ParsedRequest::SessionFind { query } => {
            session::handle_session_find(profile, None, &query, session, sessions, None)
        }
        ParsedRequest::SessionOutline => {
            session::handle_session_outline(profile, session, sessions, None)
        }
        ParsedRequest::Resources {
            want_tasks,
            want_workflows,
        } => resources::handle_resources(profile, want_tasks, want_workflows, None),
    }
}
