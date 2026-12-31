//! Global conversation search (`action: "search"`), matching
//! `native/desktop/preview/live-search.ts`, `native/desktop/preview/live-admin-archives.ts`,
//! and `src/agent-host/sessions/thread-pages.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicBool;

use serde_json::{Map, Value, json};

use crate::desktop::profile::ProfileLock;

use super::archives::ArchiveSearchState;
use super::fallback::{ScanBudget, scan_thread_global};
use super::fold::query_words;
use super::index::{reconcile_with_open_threads, recover_with_open_threads};
use super::redact::{
    message_anchor, parse_entry_id, process_home_dir, redact_log_text_with_home,
    safe_line_with_home,
};
use super::state::{
    ERR_CANCELLED, ERR_NEEDS_HOST, ProfileCatalog, SearchCandidate, SearchIndexDb,
    SearchIndexProbe, SearchSnippet, check_cancelled, inspect_threads_schema, listed_set,
    open_threads_db, read_thread_states, validate_profile_root,
};

const HOST_HITS: usize = 100;
const MAX_HITS: usize = 50;
const SNIPPET_UNITS: usize = 200;

#[inline]
fn map_post_mutation_err(err: &'static str, mutated: bool) -> &'static str {
    if mutated && err == ERR_NEEDS_HOST {
        "request_failed"
    } else {
        err
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_global_search(
    profile: &Path,
    owned: Option<&ProfileLock>,
    query: &str,
    include_archived: bool,
    sessions: &[(String, String)],
    archive_state: Option<&mut ArchiveSearchState>,
    now_ms: u64,
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    if include_archived && archive_state.is_none() {
        return Err(ERR_NEEDS_HOST);
    }
    check_cancelled(cancel)?;

    let words = query_words(query);
    if words.is_empty() {
        return Err("invalid_request");
    }

    if !validate_profile_root(profile)? {
        return empty_search_response(
            include_archived,
            archive_state,
            &words,
            None,
            now_ms,
            cancel,
        );
    }

    let threads_opt = open_threads_db(profile)?;
    let (threads_conn, threads_schema, thread_states) = match threads_opt {
        Some(conn) => {
            let schema = inspect_threads_schema(&conn)?;
            let states = read_thread_states(&conn)?;
            (Some(conn), Some(schema), states)
        }
        None => (None, None, HashMap::new()),
    };

    if thread_states.is_empty() {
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
            cancel,
        );
    }

    let catalog = ProfileCatalog::load(profile)?;
    if !catalog.sessions_present {
        return Err(ERR_NEEDS_HOST);
    }

    let listed = listed_set(sessions);
    for session_id in thread_states.keys() {
        if listed.contains(session_id.as_str()) && !catalog.sessions.contains_key(session_id) {
            return Err(ERR_NEEDS_HOST);
        }
    }
    if owned.is_some() {
        // Pre-validate all bot_work visibility before any index write so we never return
        // `needs_host` after side effects.
        catalog.validate_bot_work_visibility()?;
    }

    check_cancelled(cancel)?;
    let probed = SearchIndexDb::probe(profile)?;
    let mut mutated = false;

    let mut index_opt = if let Some(lock) = owned {
        let mut need_sync = false;
        let mut force_recover = false;
        let ready = match probed {
            SearchIndexProbe::Missing | SearchIndexProbe::Damaged => {
                need_sync = true;
                None
            }
            SearchIndexProbe::Ready(index) => {
                match (index.marks(), index.build()) {
                    (Ok(index_marks), Ok(build)) => {
                        if build.is_some() {
                            need_sync = true;
                        } else {
                            for (session_id, state) in &thread_states {
                                if !catalog.is_searchable(session_id, include_archived)? {
                                    continue;
                                }
                                if index_marks.get(session_id).copied() != Some(state.updated_at) {
                                    need_sync = true;
                                    break;
                                }
                            }
                        }
                    }
                    _ => {
                        need_sync = true;
                        force_recover = true;
                    }
                }
                if need_sync {
                    drop(index);
                    None
                } else {
                    Some(index)
                }
            }
        };
        if need_sync {
            let _ = if force_recover {
                recover_with_open_threads(
                    lock,
                    &catalog,
                    threads_conn.as_ref(),
                    threads_schema.as_ref(),
                    &thread_states,
                    cancel,
                )?
            } else {
                reconcile_with_open_threads(
                    lock,
                    &catalog,
                    threads_conn.as_ref(),
                    threads_schema.as_ref(),
                    &thread_states,
                    cancel,
                )?
            };
            mutated = true;
            SearchIndexDb::open(profile).map_err(|e| map_post_mutation_err(e, mutated))?
        } else {
            ready
        }
    } else {
        match probed {
            SearchIndexProbe::Missing => None,
            SearchIndexProbe::Ready(index) => Some(index),
            SearchIndexProbe::Damaged => return Err(ERR_NEEDS_HOST),
        }
    };

    let index_marks = match index_opt.as_ref() {
        Some(index) => index
            .marks()
            .map_err(|e| map_post_mutation_err(e, mutated))?,
        None => HashMap::new(),
    };

    let mut stale_sessions: Vec<(&str, i64)> = Vec::new();
    let mut stale_ids: HashSet<&str> = HashSet::new();

    for (session_id, state) in &thread_states {
        if !catalog
            .is_searchable(session_id, include_archived)
            .map_err(|e| map_post_mutation_err(e, mutated))?
        {
            continue;
        }
        if index_marks.get(session_id).copied() != Some(state.updated_at) {
            stale_sessions.push((session_id.as_str(), state.updated_at));
            stale_ids.insert(session_id.as_str());
        }
    }

    let mut fresh_candidates: Vec<SearchCandidate> = Vec::new();
    let find_result = index_opt.as_ref().map(|index| index.find(&words, cancel));
    if let Some(res) = find_result {
        let found = match res {
            Ok(rows) => rows,
            Err(err) if err == ERR_CANCELLED => return Err(ERR_CANCELLED),
            Err(err) => {
                if let Some(lock) = owned
                    && !mutated
                {
                    // Latent FTS5 shadow-page corruption discovered on query: recover once.
                    drop(index_opt.take());
                    let _ = recover_with_open_threads(
                        lock,
                        &catalog,
                        threads_conn.as_ref(),
                        threads_schema.as_ref(),
                        &thread_states,
                        cancel,
                    )?;
                    mutated = true;
                    stale_sessions.clear();
                    stale_ids.clear();
                    index_opt = SearchIndexDb::open(profile)
                        .map_err(|e| map_post_mutation_err(e, mutated))?;
                    let rebuilt_marks = match index_opt.as_ref() {
                        Some(rebuilt) => rebuilt
                            .marks()
                            .map_err(|e| map_post_mutation_err(e, mutated))?,
                        None => HashMap::new(),
                    };
                    for (session_id, state) in &thread_states {
                        if !catalog
                            .is_searchable(session_id, include_archived)
                            .map_err(|e| map_post_mutation_err(e, mutated))?
                        {
                            continue;
                        }
                        if rebuilt_marks.get(session_id).copied() != Some(state.updated_at) {
                            stale_sessions.push((session_id.as_str(), state.updated_at));
                            stale_ids.insert(session_id.as_str());
                        }
                    }
                    match index_opt.as_ref() {
                        Some(rebuilt) => rebuilt
                            .find(&words, cancel)
                            .map_err(|e| map_post_mutation_err(e, mutated))?,
                        None => Vec::new(),
                    }
                } else {
                    return Err(map_post_mutation_err(err, mutated));
                }
            }
        };
        for candidate in found {
            if !thread_states.contains_key(&candidate.session_id)
                || stale_ids.contains(candidate.session_id.as_str())
            {
                continue;
            }
            if catalog
                .is_searchable(&candidate.session_id, include_archived)
                .map_err(|e| map_post_mutation_err(e, mutated))?
            {
                fresh_candidates.push(candidate);
            }
        }
    }

    let mut fallback_candidates: Vec<SearchCandidate> = Vec::new();
    let mut snippets: HashMap<String, SearchSnippet> = HashMap::new();
    if !stale_sessions.is_empty() {
        let conn = threads_conn
            .as_ref()
            .ok_or_else(|| map_post_mutation_err(ERR_NEEDS_HOST, mutated))?;
        let schema = threads_schema
            .as_ref()
            .ok_or_else(|| map_post_mutation_err(ERR_NEEDS_HOST, mutated))?;
        // Scan newest differing sessions first so we can stop once top `HOST_HITS` cannot change.
        stale_sessions.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let mut budget = ScanBudget::for_global();
        for (session_id, updated_at) in stale_sessions {
            check_cancelled(cancel)?;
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
            if let Some(found) = scan_thread_global(
                conn,
                schema,
                session_id,
                updated_at,
                &words,
                &mut budget,
                cancel,
            )
            .map_err(|e| map_post_mutation_err(e, mutated))?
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

    let snippet_res = if let Some(index) = index_opt.as_ref() {
        let need_index_snippets: Vec<&SearchCandidate> = merged
            .iter()
            .filter(|pick| !snippets.contains_key(&pick.session_id))
            .collect();
        if need_index_snippets.is_empty() {
            Ok(HashMap::new())
        } else {
            index.snippets(&words[0], &need_index_snippets, cancel)
        }
    } else {
        Ok(HashMap::new())
    };
    match snippet_res {
        Ok(found_snippets) => snippets.extend(found_snippets),
        Err(err) if err == ERR_CANCELLED => return Err(ERR_CANCELLED),
        Err(err) => {
            if let Some(lock) = owned
                && !mutated
            {
                // Latent corruption in `message` pages discovered during snippet read: recover once.
                drop(index_opt.take());
                let _ = recover_with_open_threads(
                    lock,
                    &catalog,
                    threads_conn.as_ref(),
                    threads_schema.as_ref(),
                    &thread_states,
                    cancel,
                )?;
                mutated = true;
                index_opt =
                    SearchIndexDb::open(profile).map_err(|e| map_post_mutation_err(e, mutated))?;
                merged.clear();
                snippets.clear();
                if let Some(rebuilt) = index_opt.as_ref() {
                    for candidate in rebuilt
                        .find(&words, cancel)
                        .map_err(|e| map_post_mutation_err(e, mutated))?
                    {
                        if thread_states.contains_key(&candidate.session_id)
                            && catalog
                                .is_searchable(&candidate.session_id, include_archived)
                                .map_err(|e| map_post_mutation_err(e, mutated))?
                        {
                            merged.push(candidate);
                        }
                    }
                    merged.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
                    merged.truncate(HOST_HITS);
                    let rebuilt_picks: Vec<&SearchCandidate> = merged.iter().collect();
                    snippets.extend(
                        rebuilt
                            .snippets(&words[0], &rebuilt_picks, cancel)
                            .map_err(|e| map_post_mutation_err(e, mutated))?,
                    );
                }
            } else {
                return Err(map_post_mutation_err(err, mutated));
            }
        }
    }
    let picks: Vec<&SearchCandidate> = merged.iter().collect();
    check_cancelled(cancel)?;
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
        check_cancelled(cancel)?;
        let state = archive_state.ok_or_else(|| map_post_mutation_err(ERR_NEEDS_HOST, mutated))?;
        let archives = state
            .build_archive_hits(Some(&catalog), &words, &archived_picks, &snippets, now_ms)
            .map_err(|e| map_post_mutation_err(e, mutated))?;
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
    cancel: Option<&AtomicBool>,
) -> Result<Value, &'static str> {
    check_cancelled(cancel)?;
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
