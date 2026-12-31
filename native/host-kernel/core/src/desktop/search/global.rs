//! Global conversation search (`action: "search"`), matching
//! `native/desktop/preview/live-search.ts`, `native/desktop/preview/live-admin-archives.ts`,
//! and `src/agent-host/sessions/thread-pages.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::archives::ArchiveSearchState;
use super::fallback::{ScanBudget, scan_thread_global};
use super::fold::query_words;
use super::redact::{
    message_anchor, parse_entry_id, process_home_dir, redact_log_text_with_home,
    safe_line_with_home,
};
use super::state::{
    ERR_NEEDS_HOST, ProfileCatalog, SearchCandidate, SearchIndexDb, SearchSnippet,
    inspect_threads_schema, listed_set, open_threads_db, read_thread_marks, validate_profile_root,
};

const HOST_HITS: usize = 100;
const MAX_HITS: usize = 50;
const SNIPPET_UNITS: usize = 200;

pub(super) fn handle_global_search(
    profile: &Path,
    query: &str,
    include_archived: bool,
    sessions: &[(String, String)],
    archive_state: Option<&mut ArchiveSearchState>,
    now_ms: u64,
) -> Result<Value, &'static str> {
    if include_archived && archive_state.is_none() {
        return Err(ERR_NEEDS_HOST);
    }

    let words = query_words(query);
    if words.is_empty() {
        return Err("invalid_request");
    }

    if !validate_profile_root(profile)? {
        return empty_search_response(include_archived, archive_state, &words, None, now_ms);
    }

    let threads_opt = open_threads_db(profile)?;
    let (threads_conn, threads_schema, thread_marks) = match threads_opt {
        Some(conn) => {
            let schema = inspect_threads_schema(&conn)?;
            let marks = read_thread_marks(&conn)?;
            (Some(conn), Some(schema), marks)
        }
        None => (None, None, HashMap::new()),
    };

    if thread_marks.is_empty() {
        let catalog = if include_archived {
            Some(ProfileCatalog::load(profile)?)
        } else {
            None
        };
        return empty_search_response(
            include_archived,
            archive_state,
            &words,
            catalog.as_ref(),
            now_ms,
        );
    }

    let catalog = ProfileCatalog::load(profile)?;
    if !catalog.sessions_present {
        return Err(ERR_NEEDS_HOST);
    }

    // Open `search-5.db` when present: invalid/corrupt DBs still fail closed with `needs_host`,
    // whereas a missing, rebuilding, or lagging index uses bounded read-only delta fallback over
    // `threads.db` for differing searchable sessions only.
    let index_opt = SearchIndexDb::open(profile)?;
    let index_marks = match index_opt.as_ref() {
        Some(index) => index.marks()?,
        None => HashMap::new(),
    };

    let listed = listed_set(sessions);
    let mut stale_sessions: Vec<(&str, i64)> = Vec::new();
    let mut stale_ids: HashSet<&str> = HashSet::new();

    for (session_id, &thread_updated_at) in &thread_marks {
        if listed.contains(session_id.as_str()) && !catalog.sessions.contains_key(session_id) {
            return Err(ERR_NEEDS_HOST);
        }
        if !catalog.is_searchable(session_id, include_archived)? {
            continue;
        }
        if index_marks.get(session_id).copied() != Some(thread_updated_at) {
            stale_sessions.push((session_id.as_str(), thread_updated_at));
            stale_ids.insert(session_id.as_str());
        }
    }

    let mut fresh_candidates: Vec<SearchCandidate> = Vec::new();
    if let Some(index) = index_opt.as_ref() {
        for candidate in index.find(&words)? {
            if !thread_marks.contains_key(&candidate.session_id)
                || stale_ids.contains(candidate.session_id.as_str())
            {
                continue;
            }
            if catalog.is_searchable(&candidate.session_id, include_archived)? {
                fresh_candidates.push(candidate);
            }
        }
    }

    let mut fallback_candidates: Vec<SearchCandidate> = Vec::new();
    let mut snippets: HashMap<String, SearchSnippet> = HashMap::new();
    if !stale_sessions.is_empty() {
        let conn = threads_conn.as_ref().ok_or(ERR_NEEDS_HOST)?;
        let schema = threads_schema.as_ref().ok_or(ERR_NEEDS_HOST)?;
        // Scan newest differing sessions first so we can stop once top `HOST_HITS` cannot change.
        stale_sessions.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let mut budget = ScanBudget::for_global();
        for (session_id, updated_at) in stale_sessions {
            let strictly_newer = fresh_candidates
                .iter()
                .take_while(|c| c.updated_at > updated_at)
                .count()
                + fallback_candidates
                    .iter()
                    .filter(|c| c.updated_at > updated_at)
                    .count();
            if strictly_newer >= HOST_HITS {
                break;
            }
            if let Some(found) =
                scan_thread_global(conn, schema, session_id, updated_at, &words, &mut budget)?
            {
                snippets.insert(found.candidate.session_id.clone(), found.snippet);
                fallback_candidates.push(found.candidate);
            }
        }
    }

    let mut merged: Vec<SearchCandidate> =
        Vec::with_capacity(fresh_candidates.len() + fallback_candidates.len());
    merged.extend(fresh_candidates);
    merged.extend(fallback_candidates);
    merged.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    merged.truncate(HOST_HITS);

    let picks: Vec<&SearchCandidate> = merged.iter().collect();
    if let Some(index) = index_opt.as_ref() {
        let need_index_snippets: Vec<&SearchCandidate> = picks
            .iter()
            .copied()
            .filter(|pick| !snippets.contains_key(&pick.session_id))
            .collect();
        if !need_index_snippets.is_empty() {
            snippets.extend(index.snippets(&words[0], &need_index_snippets)?);
        }
    }
    let home = process_home_dir();
    let home_ref = home.as_deref();

    let mut hits: Vec<Value> = Vec::with_capacity(picks.len().min(MAX_HITS));
    let mut seen: HashSet<&str> = HashSet::new();
    let mut archived_picks: Vec<&SearchCandidate> = Vec::new();
    let mut limited = false;

    for pick in &picks {
        let Some(record) = catalog.sessions.get(&pick.session_id) else {
            continue;
        };
        if catalog.is_archived(record) {
            if include_archived {
                archived_picks.push(pick);
            }
            continue;
        }
        if catalog.is_project_archived(record) {
            continue;
        }
        let Some(snippet_row) = snippets.get(&pick.session_id) else {
            continue;
        };
        let Some(key) = parse_entry_id(&pick.session_id) else {
            continue;
        };
        if seen.contains(key)
            || !listed.contains(key)
            || redact_log_text_with_home(key, home_ref, cfg!(windows)) != key
        {
            continue;
        }
        if hits.len() == MAX_HITS {
            limited = true;
            continue;
        }

        let Some(entry_id) = parse_entry_id(&snippet_row.entry_id) else {
            return Err("request_failed");
        };
        if snippet_row.role != "user" && snippet_row.role != "agent" {
            return Err("request_failed");
        }
        let matches_u32 = u32::try_from(pick.matches).map_err(|_| "request_failed")?;
        if matches_u32 == 0 {
            return Err("request_failed");
        }
        let cleaned = safe_line_with_home(&snippet_row.snippet, SNIPPET_UNITS, home_ref);
        if cleaned.is_empty() {
            return Err("request_failed");
        }

        let mut obj = Map::with_capacity(4);
        obj.insert("sessionId".to_owned(), Value::String(key.to_owned()));
        obj.insert(
            "anchor".to_owned(),
            Value::String(message_anchor(key, entry_id)),
        );
        obj.insert("snippet".to_owned(), Value::String(cleaned));
        obj.insert("matches".to_owned(), json!(matches_u32));
        hits.push(Value::Object(obj));
        seen.insert(key);
    }

    let mut response = Map::with_capacity(4);
    response.insert("hits".to_owned(), Value::Array(hits));
    response.insert("indexing".to_owned(), Value::Bool(false));
    response.insert("limited".to_owned(), Value::Bool(limited));
    if include_archived {
        let state = archive_state.ok_or(ERR_NEEDS_HOST)?;
        let archives =
            state.build_archive_hits(Some(&catalog), &words, &archived_picks, &snippets, now_ms)?;
        response.insert("archives".to_owned(), archives);
    }

    Ok(Value::Object(response))
}

fn empty_search_response(
    include_archived: bool,
    archive_state: Option<&mut ArchiveSearchState>,
    words: &[String],
    catalog: Option<&ProfileCatalog>,
    now_ms: u64,
) -> Result<Value, &'static str> {
    if !include_archived {
        return Ok(json!({
            "hits": [],
            "indexing": false,
            "limited": false,
        }));
    }
    let state = archive_state.ok_or(ERR_NEEDS_HOST)?;
    let empty_snippets = HashMap::new();
    let archives = state.build_archive_hits(catalog, words, &[], &empty_snippets, now_ms)?;
    Ok(json!({
        "hits": [],
        "indexing": false,
        "limited": false,
        "archives": archives,
    }))
}
