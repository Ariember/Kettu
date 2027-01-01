//! SQLite persistence and wire projections for PR AutoFix watches
//! (`autofix_watches` in `<profile>/state/threads.db`).
//!
//! Mirrors `src/agent-host/autofix/service.ts`, `src/agent-host/threads/db.ts`,
//! and `native/desktop/preview/live-board.ts`.

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};

use super::github::{PullRequestInfo, is_auto_fix_eligible};
use super::{is_symlink_or_reparse, same_profile_path, sanitize_autofix_summary};

const SQLITE_BUSY_TIMEOUT_MS: u64 = 250;
const MAX_THREAD_DB_SCHEMA_VERSION: i64 = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoFixWatch {
    pub pr_url: String,
    pub project_path: String,
    pub owner: String,
    pub repo: String,
    pub number: u64,
    pub head_branch: String,
    pub base_branch: String,
    pub phase: String,
    pub last_head_sha: Option<String>,
    pub last_review_id: Option<String>,
    pub last_trigger_digest: Option<String>,
    pub pushed_sha: Option<String>,
    pub fail_count: u32,
    pub attempt_count: u32,
    pub halt_reason: Option<String>,
    pub summary: Option<String>,
    pub session_id: Option<String>,
    pub worktree_isolated: bool,
    pub updated_at: u64,
}

pub fn project_autofix_watch(watch: &AutoFixWatch) -> Value {
    json!({
        "prUrl": watch.pr_url,
        "phase": watch.phase,
        "summary": sanitize_autofix_summary(watch.summary.as_deref(), 160),
        "haltReason": sanitize_autofix_summary(watch.halt_reason.as_deref(), 160),
        "failCount": watch.fail_count,
        "attemptCount": watch.attempt_count,
        "updatedAt": watch.updated_at,
    })
}

fn row_to_watch(row: &rusqlite::Row<'_>) -> rusqlite::Result<AutoFixWatch> {
    let number: i64 = row.get(4)?;
    let fail_count: i64 = row.get(12)?;
    let attempt_count: i64 = row.get(13)?;
    let worktree_isolated: i64 = row.get(17)?;
    let updated_at: i64 = row.get(18)?;
    Ok(AutoFixWatch {
        pr_url: row.get(0)?,
        project_path: row.get(1)?,
        owner: row.get(2)?,
        repo: row.get(3)?,
        number: number.max(0) as u64,
        head_branch: row.get(5)?,
        base_branch: row.get(6)?,
        phase: row.get(7)?,
        last_head_sha: row.get(8)?,
        last_review_id: row.get(9)?,
        last_trigger_digest: row.get(10)?,
        pushed_sha: row.get(11)?,
        fail_count: fail_count.clamp(0, i64::from(u32::MAX)) as u32,
        attempt_count: attempt_count.clamp(0, i64::from(u32::MAX)) as u32,
        halt_reason: row.get(14)?,
        summary: row.get(15)?,
        session_id: row.get(16)?,
        worktree_isolated: worktree_isolated != 0,
        updated_at: updated_at.max(0) as u64,
    })
}

fn table_exists(conn: &Connection, table: &str) -> Result<bool, &'static str> {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        params![table],
        |_| Ok(()),
    )
    .optional()
    .map(|v| v.is_some())
    .map_err(|_| "request_failed")
}

fn open_read(profile: &Path) -> Result<Option<Connection>, &'static str> {
    let Some((db_path, meta)) =
        super::super::catalog::probe_rel_entry(profile, &["state", "threads.db"])
            .map_err(|_| "request_failed")?
    else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("request_failed");
    }
    let conn = super::super::read_database(&db_path).map_err(|err| match err {
        "operation_restricted" => "operation_restricted",
        _ => "request_failed",
    })?;
    let _ = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS));
    if !table_exists(&conn, "autofix_watches")? {
        return Ok(None);
    }
    Ok(Some(conn))
}

fn open_write(profile: &Path) -> Result<Connection, &'static str> {
    super::super::threads::create_if_missing(profile)?;
    let (db_path, meta) = super::super::catalog::probe_rel_entry(profile, &["state", "threads.db"])
        .map_err(|_| "request_failed")?
        .ok_or("request_failed")?;
    if !meta.is_file() {
        return Err("request_failed");
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut side = db_path.as_os_str().to_owned();
        side.push(suffix);
        match fs::symlink_metadata(&side) {
            Ok(side_meta) => {
                if is_symlink_or_reparse(&side_meta) || !side_meta.is_file() {
                    return Err("operation_restricted");
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err("request_failed"),
        }
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(&db_path, flags).map_err(|_| "request_failed")?;
    conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
        .map_err(|_| "request_failed")?;
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| "request_failed")?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| "request_failed")?;
    if !(0..=MAX_THREAD_DB_SCHEMA_VERSION).contains(&version) {
        return Err("request_failed");
    }
    if !table_exists(&conn, "autofix_watches")? {
        return Err("request_failed");
    }
    Ok(conn)
}

fn get_watch_conn(conn: &Connection, pr_url: &str) -> Result<Option<AutoFixWatch>, &'static str> {
    conn.query_row(
        "SELECT pr_url, project_path, owner, repo, number, head_branch, base_branch, \
         phase, last_head_sha, last_review_id, last_trigger_digest, pushed_sha, \
         fail_count, attempt_count, halt_reason, summary, session_id, \
         worktree_isolated, updated_at \
         FROM autofix_watches WHERE pr_url = ?1",
        params![pr_url],
        row_to_watch,
    )
    .optional()
    .map_err(|_| "request_failed")
}

fn put_watch_conn(conn: &Connection, watch: &AutoFixWatch) -> Result<(), &'static str> {
    conn.execute(
        "INSERT INTO autofix_watches ( \
           pr_url, project_path, owner, repo, number, head_branch, base_branch, \
           phase, last_head_sha, last_review_id, last_trigger_digest, pushed_sha, \
           fail_count, attempt_count, halt_reason, summary, session_id, \
           worktree_isolated, updated_at \
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19) \
         ON CONFLICT (pr_url) DO UPDATE SET \
           project_path = excluded.project_path, \
           owner = excluded.owner, \
           repo = excluded.repo, \
           number = excluded.number, \
           head_branch = excluded.head_branch, \
           base_branch = excluded.base_branch, \
           phase = excluded.phase, \
           last_head_sha = excluded.last_head_sha, \
           last_review_id = excluded.last_review_id, \
           last_trigger_digest = excluded.last_trigger_digest, \
           pushed_sha = excluded.pushed_sha, \
           fail_count = excluded.fail_count, \
           attempt_count = excluded.attempt_count, \
           halt_reason = excluded.halt_reason, \
           summary = excluded.summary, \
           session_id = excluded.session_id, \
           worktree_isolated = excluded.worktree_isolated, \
           updated_at = excluded.updated_at",
        params![
            watch.pr_url,
            watch.project_path,
            watch.owner,
            watch.repo,
            watch.number as i64,
            watch.head_branch,
            watch.base_branch,
            watch.phase,
            watch.last_head_sha,
            watch.last_review_id,
            watch.last_trigger_digest,
            watch.pushed_sha,
            i64::from(watch.fail_count),
            i64::from(watch.attempt_count),
            watch.halt_reason,
            watch.summary,
            watch.session_id,
            if watch.worktree_isolated { 1i64 } else { 0i64 },
            watch.updated_at as i64,
        ],
    )
    .map(|_| ())
    .map_err(|_| "request_failed")
}

pub fn snapshot_for_project(
    profile: &Path,
    project_path: &str,
    url_filter: &HashSet<String>,
) -> Result<Vec<AutoFixWatch>, &'static str> {
    if project_path.is_empty() || url_filter.is_empty() {
        return Ok(Vec::new());
    }
    let Some(conn) = open_read(profile)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn
        .prepare(
            "SELECT pr_url, project_path, owner, repo, number, head_branch, base_branch, \
             phase, last_head_sha, last_review_id, last_trigger_digest, pushed_sha, \
             fail_count, attempt_count, halt_reason, summary, session_id, \
             worktree_isolated, updated_at \
             FROM autofix_watches ORDER BY updated_at DESC",
        )
        .map_err(|_| "request_failed")?;
    let rows = stmt
        .query_map([], row_to_watch)
        .map_err(|_| "request_failed")?;
    let mut out = Vec::new();
    for item in rows {
        let watch = item.map_err(|_| "request_failed")?;
        if url_filter.contains(&watch.pr_url)
            && same_profile_path(&watch.project_path, project_path)
        {
            out.push(watch);
        }
    }
    Ok(out)
}

pub fn get_watch(profile: &Path, pr_url: &str) -> Result<Option<AutoFixWatch>, &'static str> {
    let Some(conn) = open_read(profile)? else {
        return Ok(None);
    };
    get_watch_conn(&conn, pr_url)
}

pub fn disable_existing_watch(
    profile: &Path,
    pr_url: &str,
    now_ms: i64,
) -> Result<Option<AutoFixWatch>, &'static str> {
    let conn = open_write(profile)?;
    let Some(existing) = get_watch_conn(&conn, pr_url)? else {
        return Ok(None);
    };
    let next = AutoFixWatch {
        phase: "idle".to_owned(),
        last_trigger_digest: None,
        fail_count: 0,
        halt_reason: None,
        summary: None,
        updated_at: now_ms.max(0) as u64,
        ..existing
    };
    put_watch_conn(&conn, &next)?;
    Ok(Some(next))
}

pub fn toggle_watch(
    profile: &Path,
    project_path: &str,
    pr: &PullRequestInfo,
    enabled: bool,
    now_ms: i64,
) -> Result<AutoFixWatch, &'static str> {
    let conn = open_write(profile)?;
    let existing = get_watch_conn(&conn, &pr.url)?;
    let updated_at = now_ms.max(0) as u64;
    let next = if !enabled {
        AutoFixWatch {
            pr_url: pr.url.clone(),
            project_path: existing
                .as_ref()
                .map(|w| w.project_path.clone())
                .unwrap_or_else(|| project_path.to_owned()),
            owner: pr.owner.clone(),
            repo: pr.repo.clone(),
            number: pr.number,
            head_branch: pr.head.clone(),
            base_branch: pr.base.clone(),
            phase: "idle".to_owned(),
            last_head_sha: pr
                .head_oid
                .clone()
                .or_else(|| existing.as_ref().and_then(|w| w.last_head_sha.clone())),
            last_review_id: existing.as_ref().and_then(|w| w.last_review_id.clone()),
            last_trigger_digest: None,
            pushed_sha: existing.as_ref().and_then(|w| w.pushed_sha.clone()),
            fail_count: 0,
            attempt_count: existing.as_ref().map_or(0, |w| w.attempt_count),
            halt_reason: None,
            summary: None,
            session_id: existing.as_ref().and_then(|w| w.session_id.clone()),
            worktree_isolated: existing.as_ref().is_some_and(|w| w.worktree_isolated),
            updated_at,
        }
    } else {
        if !is_auto_fix_eligible(pr) {
            return Err("operation_restricted");
        }
        AutoFixWatch {
            pr_url: pr.url.clone(),
            project_path: project_path.to_owned(),
            owner: pr.owner.clone(),
            repo: pr.repo.clone(),
            number: pr.number,
            head_branch: pr.head.clone(),
            base_branch: pr.base.clone(),
            phase: "watching".to_owned(),
            last_head_sha: pr
                .head_oid
                .clone()
                .or_else(|| existing.as_ref().and_then(|w| w.last_head_sha.clone())),
            last_review_id: existing.as_ref().and_then(|w| w.last_review_id.clone()),
            last_trigger_digest: None,
            pushed_sha: None,
            fail_count: 0,
            attempt_count: existing.as_ref().map_or(0, |w| w.attempt_count),
            halt_reason: None,
            summary: sanitize_autofix_summary(Some("Watching PR checks and review"), 140),
            session_id: existing.as_ref().and_then(|w| w.session_id.clone()),
            worktree_isolated: false,
            updated_at,
        }
    };
    put_watch_conn(&conn, &next)?;
    Ok(next)
}

pub fn retry_watch(
    profile: &Path,
    pr_url: &str,
    now_ms: i64,
) -> Result<AutoFixWatch, &'static str> {
    let conn = open_write(profile)?;
    let existing = get_watch_conn(&conn, pr_url)?.ok_or("not_found")?;
    if existing.phase == "idle" {
        return Err("invalid_request");
    }
    if existing.phase == "fixing" {
        return Err("conflict");
    }
    let next = AutoFixWatch {
        phase: "watching".to_owned(),
        fail_count: 0,
        halt_reason: None,
        last_trigger_digest: None,
        last_review_id: None,
        pushed_sha: None,
        summary: sanitize_autofix_summary(Some("Retrying AutoFix watch"), 140),
        updated_at: now_ms.max(0) as u64,
        ..existing
    };
    put_watch_conn(&conn, &next)?;
    Ok(next)
}
