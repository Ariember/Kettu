//! Paginated and filtered repository branch graph reader (`graph` action).
//!
//! Mirrors `readBranchGraph` / `readBranchGraphRefs` in `src/agent-host/git/graph.ts`
//! and `graphForPane` in `native/desktop/preview/live-git.ts`.

use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::details::sanitize_display;
use super::filter::{
    AuthorQueryClause, GIT_GRAPH_MAX_LIMIT, GIT_GRAPH_MAX_SKIP, LogArgsOptions, NormalizedFilter,
    build_author_query_clauses, build_branch_graph_log_args, commit_matches_all_paths,
    parse_graph_options,
};
use super::parse::{
    GraphLogEntry, GraphRef, GraphRefKind, parse_branch_graph_refs, parse_config_remotes,
    parse_graph_log, parse_oid_lines, trim_js, utf16_len,
};
use super::{History, LIST_BUDGET, MAX_GRAPH_OIDS, REQUEST_FAILED};

const HEADS_PREFIX: &str = "refs/heads/";
const LOCAL_ONLY_MAX_COUNT: usize = GIT_GRAPH_MAX_SKIP + GIT_GRAPH_MAX_LIMIT + 1;
const MULTI_PATH_SCAN_CAP: usize = 20_000;
const MAX_REFS_PER_COMMIT: usize = 8;
const MAX_CO_AUTHORS_PER_COMMIT: usize = 8;

struct RefsSnapshot {
    head_oid: Option<String>,
    current_branch: Option<String>,
    detached: bool,
    refs_by_oid: HashMap<String, Vec<GraphRef>>,
    known_refs: HashSet<String>,
    local_only_oids: Option<HashSet<String>>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn read_graph<R, S, O>(
    history: &mut History,
    root: &Path,
    status: &Value,
    data: &Value,
    run_git: &mut R,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
    is_oid: &O,
) -> Result<Value, &'static str>
where
    R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
    O: Fn(&str) -> bool,
{
    let opts = parse_graph_options(data)?;
    let snapshot = read_refs_snapshot(root, status, run_git, safe, redact, is_oid)?;

    // Empty repository with no commits on any ref, or unborn HEAD in `head` scope.
    if snapshot.head_oid.is_none()
        && (opts.head || (opts.git_ref.is_none() && snapshot.refs_by_oid.is_empty()))
    {
        return Ok(empty_page(
            None,
            snapshot.current_branch.as_deref(),
            false,
            opts.skip,
        ));
    }

    // Requested ref does not exist in the repository.
    if let Some(ref target_ref) = opts.git_ref
        && !snapshot.known_refs.contains(target_ref)
    {
        return Ok(empty_page(
            snapshot.head_oid.as_deref(),
            snapshot.current_branch.as_deref(),
            snapshot.detached,
            opts.skip,
        ));
    }

    let mut rev_args: Vec<&str> = Vec::with_capacity(4);
    if let Some(ref target_ref) = opts.git_ref {
        rev_args.push(target_ref.as_str());
    } else if opts.head {
        rev_args.push("HEAD");
        rev_args.push("--first-parent");
    } else {
        rev_args.push("--branches");
        rev_args.push("--remotes");
        rev_args.push("--tags");
        if snapshot.head_oid.is_some() {
            rev_args.push("HEAD");
        }
    }

    let (page_entries, has_more) = match opts.filter.as_ref() {
        None => {
            let args = build_branch_graph_log_args(&LogArgsOptions {
                rev_args: &rev_args,
                skip: opts.skip,
                max_count: opts.limit + 1,
                stats: opts.stats,
                filter: None,
                author_clause: None,
                include_changed_paths: false,
                include_commit_time: false,
            });
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let raw = run_git(root, &arg_refs)?;
            let mut parsed = parse_graph_log(&raw, false, false, opts.stats, true, is_oid);
            let has_more = parsed.len() > opts.limit;
            parsed.truncate(opts.limit);
            (parsed, has_more)
        }
        Some(filter) if filter.authors.is_empty() && filter.paths.len() <= 1 => {
            let args = build_branch_graph_log_args(&LogArgsOptions {
                rev_args: &rev_args,
                skip: opts.skip,
                max_count: opts.limit + 1,
                stats: opts.stats,
                filter: Some(filter),
                author_clause: None,
                include_changed_paths: false,
                include_commit_time: false,
            });
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let raw = run_git(root, &arg_refs)?;
            let mut parsed = parse_graph_log(&raw, false, false, opts.stats, true, is_oid);
            let has_more = parsed.len() > opts.limit;
            parsed.truncate(opts.limit);
            (parsed, has_more)
        }
        Some(filter) => {
            let clauses = build_author_query_clauses(&filter.authors);
            let need = opts.skip.saturating_add(opts.limit).saturating_add(1);
            let mut clause_lists = Vec::with_capacity(clauses.len());
            for clause in &clauses {
                let list = run_log_clause(
                    root, &rev_args, filter, clause, need, opts.stats, run_git, is_oid,
                )?;
                clause_lists.push(list);
            }
            let merged = merge_clause_entries(clause_lists);
            let has_more = merged.len() > opts.skip.saturating_add(opts.limit);
            let start = opts.skip.min(merged.len());
            let end = opts.skip.saturating_add(opts.limit).min(merged.len());
            (merged[start..end].to_vec(), has_more)
        }
    };

    project_graph_page(
        history,
        &snapshot,
        &page_entries,
        opts.skip,
        has_more,
        safe,
        redact,
        is_oid,
    )
}

fn empty_page(
    head_oid: Option<&str>,
    current_branch: Option<&str>,
    detached: bool,
    skip: usize,
) -> Value {
    json!({
        "commits": [],
        "headOid": head_oid,
        "currentBranch": current_branch,
        "detached": detached,
        "hasMore": false,
        "nextSkip": skip,
        "omitted": 0,
    })
}

fn read_refs_snapshot<R, S, O>(
    root: &Path,
    status: &Value,
    run_git: &mut R,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
    is_oid: &O,
) -> Result<RefsSnapshot, &'static str>
where
    R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
    O: Fn(&str) -> bool,
{
    let raw_refs = run_git(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(symref)%00%(upstream)%00%(upstream:trackshort)%00",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )?;
    let raw_config = run_git(root, &["config", "-z", "--list"])?;
    let remotes = parse_config_remotes(&raw_config);

    let (head_oid, current_branch, detached) =
        if status.get("oid").and_then(Value::as_str).is_some() {
            let raw_head = run_git(root, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
            let head = trim_js(&raw_head);
            if !is_oid(head) {
                return Err(REQUEST_FAILED);
            }
            let raw_sym = run_git(root, &["rev-parse", "--symbolic-full-name", "HEAD"])?;
            let sym = trim_js(&raw_sym);
            let branch = sym.strip_prefix(HEADS_PREFIX).map(str::to_owned);
            let is_detached = branch.is_none();
            (Some(head.to_owned()), branch, is_detached)
        } else {
            let raw_sym = run_git(root, &["symbolic-ref", "--quiet", "HEAD"])?;
            let sym = trim_js(&raw_sym);
            let branch = sym.strip_prefix(HEADS_PREFIX).map(str::to_owned);
            (None, branch, false)
        };

    let shown_current_branch = current_branch
        .as_deref()
        .map(|b| sanitize_display(b, safe, redact))
        .transpose()?;

    let parsed_refs = parse_branch_graph_refs(
        &raw_refs,
        current_branch.as_deref(),
        detached.then_some(head_oid.as_deref()).flatten(),
        &remotes,
        is_oid,
    );

    let has_remote_ref = parsed_refs
        .refs_by_oid
        .values()
        .any(|refs| refs.iter().any(|r| r.kind == GraphRefKind::Remote));

    let local_only_oids = if has_remote_ref {
        let max_arg = format!("--max-count={LOCAL_ONLY_MAX_COUNT}");
        let mut rev_list_args = vec!["rev-list", max_arg.as_str(), "--branches", "--tags"];
        if head_oid.is_some() {
            rev_list_args.push("HEAD");
        }
        rev_list_args.push("--not");
        rev_list_args.push("--remotes");
        let raw_local = run_git(root, &rev_list_args)?;
        Some(parse_oid_lines(&raw_local, is_oid))
    } else {
        None
    };

    Ok(RefsSnapshot {
        head_oid,
        current_branch: shown_current_branch,
        detached,
        refs_by_oid: parsed_refs.refs_by_oid,
        known_refs: parsed_refs.known_refs,
        local_only_oids,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_log_clause<R, O>(
    root: &Path,
    rev_args: &[&str],
    filter: &NormalizedFilter,
    author_clause: &AuthorQueryClause,
    need: usize,
    stats: bool,
    run_git: &mut R,
    is_oid: &O,
) -> Result<Vec<GraphLogEntry>, &'static str>
where
    R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
    O: Fn(&str) -> bool,
{
    if filter.paths.len() <= 1 {
        let args = build_branch_graph_log_args(&LogArgsOptions {
            rev_args,
            skip: 0,
            max_count: need,
            stats,
            filter: Some(filter),
            author_clause: Some(author_clause),
            include_changed_paths: false,
            include_commit_time: true,
        });
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let raw = run_git(root, &arg_refs)?;
        return Ok(parse_graph_log(&raw, true, false, stats, false, is_oid));
    }

    let mut matched = Vec::new();
    let chunk_size = need.saturating_mul(2).clamp(200, 500);
    let mut raw_skip = 0usize;

    while matched.len() < need && raw_skip < MULTI_PATH_SCAN_CAP {
        let args = build_branch_graph_log_args(&LogArgsOptions {
            rev_args,
            skip: raw_skip,
            max_count: chunk_size,
            stats,
            filter: Some(filter),
            author_clause: Some(author_clause),
            include_changed_paths: true,
            include_commit_time: true,
        });
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let raw = run_git(root, &arg_refs)?;
        let chunk = parse_graph_log(&raw, true, true, stats, false, is_oid);
        let chunk_len = chunk.len();
        for entry in chunk {
            let paths = entry.changed_paths.as_deref().unwrap_or(&[]);
            if commit_matches_all_paths(paths, &filter.paths) {
                matched.push(entry);
                if matched.len() >= need {
                    break;
                }
            }
        }
        if chunk_len < chunk_size {
            break;
        }
        raw_skip = raw_skip.saturating_add(chunk_len);
    }

    Ok(matched)
}

fn merge_clause_entries(lists: Vec<Vec<GraphLogEntry>>) -> Vec<GraphLogEntry> {
    let mut by_oid: HashMap<String, GraphLogEntry> = HashMap::new();
    for list in lists {
        for entry in list {
            by_oid.entry(entry.oid.clone()).or_insert(entry);
        }
    }
    let mut merged: Vec<GraphLogEntry> = by_oid.into_values().collect();
    merged.sort_by(|a, b| {
        b.commit_time
            .cmp(&a.commit_time)
            .then_with(|| b.time.cmp(&a.time))
            .then_with(|| a.oid.cmp(&b.oid))
    });
    merged
}

#[allow(clippy::too_many_arguments)]
fn project_graph_page<S, O>(
    history: &mut History,
    snapshot: &RefsSnapshot,
    page_entries: &[GraphLogEntry],
    skip: usize,
    has_more: bool,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
    is_oid: &O,
) -> Result<Value, &'static str>
where
    S: Fn(&str) -> bool,
    O: Fn(&str) -> bool,
{
    struct PreparedEntry<'a> {
        entry: &'a GraphLogEntry,
        subject: String,
        author_name: String,
        refs: Vec<Value>,
        co_authors: Vec<Value>,
    }

    // Validate and sanitize display text across the entire page before mutating history state.
    let mut prepared = Vec::with_capacity(page_entries.len());
    for entry in page_entries {
        if !is_oid(&entry.oid) {
            continue;
        }
        let subject = sanitize_display(&entry.subject, safe, redact)?;
        let author_name = sanitize_display(&entry.author_name, safe, redact)?;
        let mut refs = Vec::new();
        if let Some(raw_refs) = snapshot.refs_by_oid.get(&entry.oid) {
            for r in raw_refs.iter().take(MAX_REFS_PER_COMMIT) {
                let name = sanitize_display(&r.name, safe, redact)?;
                let mut obj = Map::new();
                obj.insert("name".to_owned(), json!(name));
                obj.insert("kind".to_owned(), json!(r.kind.as_str()));
                obj.insert("current".to_owned(), json!(r.current));
                if r.covered_by_local {
                    obj.insert("coveredByLocal".to_owned(), json!(true));
                }
                refs.push(Value::Object(obj));
            }
        }
        let mut co_authors = Vec::new();
        for co in entry.co_authors.iter().take(MAX_CO_AUTHORS_PER_COMMIT) {
            let name = sanitize_display(&co.name, safe, redact)?;
            let email = sanitize_display(&co.email, safe, redact)?;
            co_authors.push(json!({ "name": name, "email": email }));
        }
        prepared.push(PreparedEntry {
            entry,
            subject,
            author_name,
            refs,
            co_authors,
        });
    }

    // Do not grant revision or avatar access for a page the caller cancelled.
    if !super::super::command::finish_read() {
        return Err("cancelled");
    }
    let mut wire_commits = Vec::with_capacity(prepared.len());
    let mut budget = LIST_BUDGET;
    let mut within_budget = true;

    for item in prepared {
        let entry = item.entry;
        let meta = history.remember_commit_author(
            &entry.oid,
            Some(&item.author_name),
            Some(&entry.author_email),
            is_oid,
        );
        if !within_budget {
            continue;
        }

        let parents: Vec<&str> = entry
            .parents
            .iter()
            .map(String::as_str)
            .filter(|oid| is_oid(oid))
            .collect();

        let cost = utf16_len(&item.subject)
            + utf16_len(&meta.author)
            + parents.len() * 44
            + item.refs.len() * 48
            + 160;
        budget -= cost as isize;
        if budget < 0 {
            within_budget = false;
            continue;
        }

        if history.graph_oids.len() < MAX_GRAPH_OIDS {
            history.graph_oids.insert(entry.oid.clone());
        }

        let on_remote = snapshot
            .local_only_oids
            .as_ref()
            .is_some_and(|local_only| !local_only.contains(&entry.oid));
        let authored_at = entry.time.checked_mul(1_000).unwrap_or(0);
        let short_oid = &entry.oid[..7.min(entry.oid.len())];

        let mut commit_obj = Map::new();
        commit_obj.insert("oid".to_owned(), json!(entry.oid));
        commit_obj.insert("shortOid".to_owned(), json!(short_oid));
        commit_obj.insert("parents".to_owned(), json!(parents));
        commit_obj.insert("subject".to_owned(), json!(item.subject));
        commit_obj.insert("author".to_owned(), json!(meta.author));
        commit_obj.insert("authorInitials".to_owned(), json!(meta.author_initials));
        commit_obj.insert("authorPalette".to_owned(), json!(meta.author_palette));
        commit_obj.insert("avatarKey".to_owned(), json!(meta.avatar_key));
        if !item.co_authors.is_empty() {
            commit_obj.insert("coAuthors".to_owned(), Value::Array(item.co_authors));
        }
        if let Some(ins) = entry.insertions {
            commit_obj.insert("insertions".to_owned(), json!(ins));
        }
        if let Some(del) = entry.deletions {
            commit_obj.insert("deletions".to_owned(), json!(del));
        }
        if !on_remote {
            commit_obj.insert("localOnly".to_owned(), json!(true));
        }
        commit_obj.insert("authoredAt".to_owned(), json!(authored_at));
        commit_obj.insert("refs".to_owned(), Value::Array(item.refs));
        wire_commits.push(Value::Object(commit_obj));
    }

    let omitted = page_entries.len().saturating_sub(wire_commits.len());
    Ok(json!({
        "commits": wire_commits,
        "headOid": snapshot.head_oid,
        "currentBranch": snapshot.current_branch,
        "detached": snapshot.detached,
        "hasMore": has_more,
        "nextSkip": skip.saturating_add(page_entries.len()),
        "omitted": omitted,
    }))
}
