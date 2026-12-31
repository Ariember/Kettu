//! Local read-only `search` desktop service.
//!
//! Mirrors `native/desktop/preview/live-search.ts`, `live-search-session.ts`, and
//! `live-admin-archives.ts` (`searchGlobal` / `read`) for:
//! - Global conversation search (`action: "search"`, both active-only and `includeArchived: true`
//!   when called through stateful [`Search`])
//! - Read-only archive transcript opening & pagination for search-issued ephemeral keys
//!   (`Search::archive_request` for `service: "sessions", action: "archives"`)
//! - Session-scoped history find (`action: "sessionFind"`)
//! - Stored session outline (`action: "sessionOutline"`)
//! - Supported resource projections (`action: "resources"`)
//!
//! When `search-5.db` is missing, rebuilding, or behind `threads.db` on specific sessions,
//! global/session/archived search falls back to bounded read-only scanning of differing sessions
//! directly from `threads.db` (including `KTGZ:` and `json_zstd` rows via `entries::read_column`)
//! without modifying any database file. Invalid databases, huge scans exceeding safety bounds,
//! corrupt/unreadable rows, and workflow libraries with YAML files fail closed with
//! `Err("needs_host")`.

mod archives;
mod extract;
mod fallback;
mod fold;
mod global;
mod redact;
mod resources;
mod session;
mod state;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde_json::{Map, Value};

pub use archives::ArchiveGrant;
use archives::ArchiveSearchState;
use fold::{long_enough, query_words, trim_js, utf16_len};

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

    /// Handles a local desktop `search` service request (including `includeArchived: true`)
    /// without starting Node.js.
    pub fn service(
        &mut self,
        profile: &Path,
        data: &Value,
        session: Option<&str>,
        sessions: &[(String, String)],
        now_ms: u64,
    ) -> Result<Value, &'static str> {
        match parse_request(data)? {
            ParsedRequest::GlobalSearch {
                query,
                include_archived,
            } => global::handle_global_search(
                profile,
                &query,
                include_archived,
                sessions,
                Some(&mut self.archives),
                now_ms,
            ),
            ParsedRequest::SessionFind { query } => {
                session::handle_session_find(profile, &query, session, sessions)
            }
            ParsedRequest::SessionOutline => {
                session::handle_session_outline(profile, session, sessions)
            }
            ParsedRequest::Resources {
                want_tasks,
                want_workflows,
            } => resources::handle_resources(profile, want_tasks, want_workflows),
        }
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
        self.archives.handle_archive_request(profile, data, now_ms)
    }
}

/// Stateless local desktop `search` service entry point kept compatible with callers that do
/// not yet own a [`Search`] state instance.
///
/// Requests with `includeArchived: true` require stateful read-only archive grants so clicked
/// archive hits can be opened safely without exposing raw session IDs; stateless calls fail
/// closed with `Err("needs_host")` on `includeArchived: true`.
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
        } => global::handle_global_search(profile, &query, include_archived, sessions, None, 0),
        ParsedRequest::SessionFind { query } => {
            session::handle_session_find(profile, &query, session, sessions)
        }
        ParsedRequest::SessionOutline => {
            session::handle_session_outline(profile, session, sessions)
        }
        ParsedRequest::Resources {
            want_tasks,
            want_workflows,
        } => resources::handle_resources(profile, want_tasks, want_workflows),
    }
}
