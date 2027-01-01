//! Commit details (`details` / `subrepoDetails`), incoming commit list
//! (`incoming`), and status commit author decoration (`decorate`).
//!
//! Mirrors `readCommitDetails` / `readIncoming` in `src/agent-host/git/details.ts`
//! and `details` / `subrepoDetails` / `incoming` / `statusCommitForPane` in
//! `native/desktop/preview/live-git.ts`.

use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::author::{AuthorMeta, register_avatar_url};
use super::parse::{
    AuthorBatchEntry, parse_author_batch, parse_commit_header, parse_incoming_log,
    parse_name_status_with_numstat, utf16_len, valid_pane_path_structural,
};
use super::{History, INVALID_REQUEST, LIST_BUDGET, REQUEST_FAILED};

const INCOMING_LOG_LIMIT: &str = "20";
const MAX_CO_AUTHORS_PER_COMMIT: usize = 8;

pub(super) fn sanitize_display<S: Fn(&str) -> bool>(
    text: &str,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
) -> Result<String, &'static str> {
    if let Some(redact) = redact {
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(REQUEST_FAILED);
        }
        Ok(redact(text))
    } else if safe(text) {
        Ok(text.to_owned())
    } else {
        Err(REQUEST_FAILED)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn read_details<R, S, O>(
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
    let oid = data
        .get("oid")
        .and_then(Value::as_str)
        .filter(|o| is_oid(o))
        .ok_or(INVALID_REQUEST)?;

    if !is_authorized_commit_oid(status, history, oid) {
        return Err(INVALID_REQUEST);
    }

    let header_raw = run_git(
        root,
        &[
            "show",
            "--no-show-signature",
            "--encoding=UTF-8",
            "-s",
            "--format=%H%x00%P%x00%an%x00%ae%x00%at%x00%B",
            oid,
            "--",
        ],
    )?;
    let names_raw = run_git(
        root,
        &[
            "show",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=",
            "-z",
            "-M",
            "--diff-merges=first-parent",
            "--name-status",
            oid,
            "--",
        ],
    )?;
    let numstat_raw = run_git(
        root,
        &[
            "show",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=",
            "-z",
            "-M",
            "--diff-merges=first-parent",
            "--numstat",
            oid,
            "--",
        ],
    )?;

    let header = parse_commit_header(&header_raw, is_oid).ok_or(REQUEST_FAILED)?;
    if header.oid != oid {
        return Err(INVALID_REQUEST);
    }
    let author_name = sanitize_display(&header.author_name, safe, redact)?;
    let subject = sanitize_display(&header.subject, safe, redact)?;
    let body = sanitize_display(&header.body, safe, redact)?;
    let mut co_authors_wire: Vec<Value> = Vec::new();
    for co in header.co_authors.iter().take(MAX_CO_AUTHORS_PER_COMMIT) {
        let name = sanitize_display(&co.name, safe, redact)?;
        let email = sanitize_display(&co.email, safe, redact)?;
        co_authors_wire.push(json!({ "name": name, "email": email }));
    }

    let parsed_files = parse_name_status_with_numstat(&names_raw, &numstat_raw);
    let (wire_files, omitted) = project_files_for_pane(&parsed_files, safe)?;

    let meta = history.remember_commit_author(
        &header.oid,
        Some(&author_name),
        Some(&header.author_email),
        is_oid,
    );
    let authored_at = header.time.checked_mul(1_000).unwrap_or(0);

    let mut wire = Map::new();
    wire.insert("files".to_owned(), Value::Array(wire_files));
    wire.insert("omitted".to_owned(), json!(omitted));
    wire.insert("oid".to_owned(), json!(header.oid));
    wire.insert("author".to_owned(), json!(meta.author));
    wire.insert("authorInitials".to_owned(), json!(meta.author_initials));
    wire.insert("authorPalette".to_owned(), json!(meta.author_palette));
    wire.insert("avatarKey".to_owned(), json!(meta.avatar_key));
    if !co_authors_wire.is_empty() {
        wire.insert("coAuthors".to_owned(), Value::Array(co_authors_wire));
    }
    wire.insert("subject".to_owned(), json!(subject));
    wire.insert("body".to_owned(), json!(body));
    wire.insert("authoredAt".to_owned(), json!(authored_at));

    let value = Value::Object(wire);
    history.revision = Some(value.clone());
    Ok(value)
}

fn is_authorized_commit_oid(status: &Value, history: &History, oid: &str) -> bool {
    if history.graph_oids.contains(oid) {
        return true;
    }
    status
        .get("commits")
        .and_then(Value::as_array)
        .is_some_and(|commits| {
            commits
                .iter()
                .any(|c| c.get("oid").and_then(Value::as_str) == Some(oid))
        })
}

fn project_files_for_pane<S: Fn(&str) -> bool>(
    files: &[super::parse::ChangedFile],
    safe: &S,
) -> Result<(Vec<Value>, usize), &'static str> {
    let mut wire = Vec::with_capacity(files.len());
    let mut budget = LIST_BUDGET;
    for file in files {
        if !valid_pane_path_structural(&file.path)
            || file
                .old_path
                .as_deref()
                .is_some_and(|old| !valid_pane_path_structural(old))
        {
            continue;
        }
        if !safe(&file.path) || file.old_path.as_deref().is_some_and(|old| !safe(old)) {
            return Err(REQUEST_FAILED);
        }
        let cost = utf16_len(&file.path) + file.old_path.as_deref().map_or(0, utf16_len) + 100;
        budget -= cost as isize;
        if budget < 0 {
            break;
        }
        wire.push(json!({
            "path": file.path,
            "oldPath": file.old_path,
            "status": file.status,
            "insertions": file.insertions,
            "deletions": file.deletions,
        }));
    }
    let omitted = files.len().saturating_sub(wire.len());
    Ok((wire, omitted))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn read_incoming<R, S, O>(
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
    let from = data
        .get("from")
        .and_then(Value::as_str)
        .filter(|&v| v == "upstream" || v == "base")
        .ok_or(INVALID_REQUEST)?;

    if status.get("oid").and_then(Value::as_str).is_none() {
        return Ok(json!({ "commits": [], "omitted": 0 }));
    }

    let target_ref = status
        .get(from)
        .and_then(|v| v.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let Some(target_ref) = target_ref else {
        return Ok(json!({ "commits": [], "omitted": 0 }));
    };

    if !is_safe_incoming_ref(target_ref) || !safe(target_ref) {
        return Err(REQUEST_FAILED);
    }

    let range = format!("HEAD..{target_ref}");
    let raw = run_git(
        root,
        &[
            "log",
            "-n",
            INCOMING_LOG_LIMIT,
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%H%x00%s%x00%at%x00%an%x00%ae",
            &range,
            "--",
        ],
    )?;

    let parsed = parse_incoming_log(&raw, is_oid);
    let mut sanitized = Vec::with_capacity(parsed.len());
    for entry in &parsed {
        let subject = sanitize_display(&entry.subject, safe, redact)?;
        let author_name = sanitize_display(&entry.author_name, safe, redact)?;
        sanitized.push((entry, subject, author_name));
    }

    let mut wire_commits = Vec::with_capacity(parsed.len());
    let mut budget = LIST_BUDGET;
    for (entry, subject, author_name) in sanitized {
        let meta = history.remember_commit_author(
            &entry.oid,
            Some(&author_name),
            Some(&entry.author_email),
            is_oid,
        );
        let cost = utf16_len(&subject) + utf16_len(&meta.author) + 128;
        budget -= cost as isize;
        if budget < 0 {
            break;
        }
        let authored_at = entry.time.checked_mul(1_000).unwrap_or(0);
        wire_commits.push(json!({
            "oid": entry.oid,
            "subject": subject,
            "author": meta.author,
            "authorInitials": meta.author_initials,
            "authorPalette": meta.author_palette,
            "avatarKey": meta.avatar_key,
            "authoredAt": authored_at,
            "pushed": true,
        }));
    }

    let omitted = parsed.len().saturating_sub(wire_commits.len());
    Ok(json!({ "commits": wire_commits, "omitted": omitted }))
}

fn is_safe_incoming_ref(target_ref: &str) -> bool {
    !target_ref.is_empty()
        && !target_ref.starts_with('-')
        && !target_ref.contains("..")
        && !target_ref.contains("@{")
        && !target_ref.chars().any(|c| c <= ' ' || c == '\x7f')
}

pub(super) fn decorate_status<R, S, O>(
    history: &mut History,
    root: &Path,
    status: &mut Value,
    run_git: &mut R,
    safe: &S,
    redact: Option<&dyn Fn(&str) -> String>,
    is_oid: &O,
) -> Result<(), &'static str>
where
    R: FnMut(&Path, &[&str]) -> Result<String, &'static str>,
    S: Fn(&str) -> bool,
    O: Fn(&str) -> bool,
{
    if status.get("kind").and_then(Value::as_str) != Some("repo") {
        return Ok(());
    }
    let Some(commits_len) = status
        .get("commits")
        .and_then(Value::as_array)
        .map(Vec::len)
    else {
        return Ok(());
    };
    if commits_len == 0 {
        return Ok(());
    }

    // Pass 1: validate inline authors and collect OIDs missing from cache.
    let mut missing_oids: Vec<String> = Vec::new();
    let mut missing_seen: HashSet<String> = HashSet::new();
    if let Some(commits) = status.get("commits").and_then(Value::as_array) {
        for commit in commits {
            let Some(obj) = commit.as_object() else {
                continue;
            };
            let Some(oid) = obj.get("oid").and_then(Value::as_str) else {
                continue;
            };
            let (inline_author, inline_email) = extract_inline_author(obj);
            if inline_author.is_some() || inline_email.is_some() {
                if let Some(a) = inline_author {
                    let _ = sanitize_display(a, safe, redact)?;
                }
                continue;
            }
            if is_oid(oid)
                && !history.authors.contains_key(oid)
                && missing_seen.insert(oid.to_owned())
            {
                missing_oids.push(oid.to_owned());
            }
        }
    }

    // Pass 2: fetch missing commit authors in one batched read-only `git show`.
    let mut fetched_map: HashMap<String, AuthorBatchEntry> = HashMap::new();
    if !missing_oids.is_empty() {
        let mut args: Vec<&str> = Vec::with_capacity(missing_oids.len() + 6);
        args.extend([
            "show",
            "-s",
            "--no-show-signature",
            "--encoding=UTF-8",
            "--format=%H%x00%an%x00%ae%x1e",
        ]);
        args.extend(missing_oids.iter().map(String::as_str));
        args.push("--");
        let raw = run_git(root, &args)?;
        let parsed = parse_author_batch(&raw, is_oid);
        for mut entry in parsed {
            entry.author_name = sanitize_display(&entry.author_name, safe, redact)?;
            fetched_map.insert(entry.oid.clone(), entry);
        }
    }

    // Pass 3: apply validated author metadata and capability avatar keys in place.
    let Some(commits) = status.get_mut("commits").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    for commit in commits {
        let Some(obj) = commit.as_object_mut() else {
            continue;
        };
        let inline_author = extract_inline_author_owned(obj);
        let inline_email = obj
            .get("authorEmail")
            .and_then(Value::as_str)
            .map(str::to_owned);
        // Never allow raw authorName / authorEmail to cross the wire.
        obj.remove("authorName");
        obj.remove("authorEmail");
        let Some(oid) = obj.get("oid").and_then(Value::as_str).map(str::to_owned) else {
            continue;
        };

        let meta: Option<AuthorMeta> = if inline_author.is_some() || inline_email.is_some() {
            let clean_author = inline_author
                .as_deref()
                .map(|a| sanitize_display(a, safe, redact))
                .transpose()?;
            Some(history.remember_commit_author(
                &oid,
                clean_author.as_deref(),
                inline_email.as_deref(),
                is_oid,
            ))
        } else if let Some(entry) = fetched_map.get(&oid) {
            Some(history.remember_commit_author(
                &oid,
                Some(&entry.author_name),
                Some(&entry.author_email),
                is_oid,
            ))
        } else if let Some(cached) = history.authors.get(&oid).cloned() {
            let avatar_key = register_avatar_url(
                &mut history.avatars,
                &mut history.avatar_order,
                cached.avatar_url.as_deref(),
            );
            Some(AuthorMeta {
                author: cached.author,
                author_initials: cached.author_initials,
                author_palette: cached.author_palette,
                avatar_key,
            })
        } else {
            None
        };

        if let Some(meta) = meta {
            if meta.author.is_empty() {
                obj.remove("author");
            } else {
                obj.insert("author".to_owned(), json!(meta.author));
            }
            obj.insert("authorInitials".to_owned(), json!(meta.author_initials));
            obj.insert("authorPalette".to_owned(), json!(meta.author_palette));
            obj.insert("avatarKey".to_owned(), json!(meta.avatar_key));
        }
    }

    Ok(())
}

fn extract_inline_author(obj: &Map<String, Value>) -> (Option<&str>, Option<&str>) {
    let raw_email = obj.get("authorEmail").and_then(Value::as_str);
    if let Some(name) = obj.get("authorName").and_then(Value::as_str) {
        return (Some(name), raw_email);
    }
    // Treat `author` as inline raw input only if not already decorated, so repeated
    // `decorate()` calls preserve cached avatar keys instead of clearing them.
    let already_decorated = obj.contains_key("authorInitials");
    let raw_author = (!already_decorated)
        .then(|| obj.get("author").and_then(Value::as_str))
        .flatten();
    (raw_author, raw_email)
}

fn extract_inline_author_owned(obj: &Map<String, Value>) -> Option<String> {
    extract_inline_author(obj).0.map(str::to_owned)
}
