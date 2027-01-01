//! Automatic Kettu publishing planner, CSP/noindex HTML policy injection,
//! and local artifact database/content bundle assembly (web, canvas, and typed
//! artifacts with embedded diagram baking).
//!
//! Mirrors `src/host-services/sharing/auto.ts`, `src/host-services/sharing/page.ts`,
//! and `src/host-services/sharing/content-files.ts`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use unicode_normalization::UnicodeNormalization;

use crate::desktop::account::store::{
    check_profile_dir, is_regular_single_link_file, is_symlink_or_reparse,
};

use super::canvas::{CANVAS_FILE, CanvasOverviewWords, parse_canvas_doc, plan_canvas_export};
use super::diagrams::{DiagramRasterizer, StaleDiagramEntry, prepare_published_diagrams};
use super::kettu::PageFile;
use super::store::{AutoState, PublishedPage, SharingFailure, SharingTarget, is_artifact_id};
use super::viewers::{
    ARTIFACT_ENTRY, ARTIFACT_RESERVED, ArtifactTypeInfo, ArtifactTypeName, PublishLocale,
    ViewerAssetsProvider, build_viewer_bundle, fence_languages,
};

pub const AUTO_QUIET_MS: u64 = 5_000;
pub const AUTO_SETTLE_MS: u64 = 1_000;
pub const AUTO_LIMITED_RETRY_MS: u64 = 5 * 60_000;
pub const AUTO_OFFLINE_RETRY_MS: u64 = 60_000;

const THREAD_DB_SCHEMA_VERSION: i64 = 20;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 500;
const MAX_VERSION_FILES: usize = 256;
const MAX_PUBLISH_FILE_BYTES: usize = 20 * 1024 * 1024;
const MAX_PUBLISH_TOTAL_BYTES: usize = 64 * 1024 * 1024;

pub const ARTIFACT_CSP: &str = "default-src 'none'; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob: https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://esm.sh https://cdn.tailwindcss.com https://fonts.googleapis.com https://fonts.gstatic.com; style-src 'self' 'unsafe-inline' https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://esm.sh https://cdn.tailwindcss.com https://fonts.googleapis.com https://fonts.gstatic.com; font-src 'self' data: https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://esm.sh https://cdn.tailwindcss.com https://fonts.googleapis.com https://fonts.gstatic.com; img-src 'self' data: blob: https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://esm.sh https://cdn.tailwindcss.com https://fonts.googleapis.com https://fonts.gstatic.com; media-src 'self' data: blob:; connect-src 'self' data: blob: https://cdnjs.cloudflare.com https://cdn.jsdelivr.net https://unpkg.com https://esm.sh https://cdn.tailwindcss.com https://fonts.googleapis.com https://fonts.gstatic.com; worker-src 'self' blob:; frame-src 'self'; form-action 'none'; base-uri 'self'";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactBrief {
    pub id: String,
    pub version: u64,
    pub created_at: u64,
    pub updated_at: u64,
    pub deleted: bool,
    pub owner_account_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoStep {
    Publish {
        id: String,
        version: u64,
    },
    Update {
        id: String,
        version: u64,
        diagrams_digest: Option<String>,
    },
}

impl AutoStep {
    pub fn id(&self) -> &str {
        match self {
            Self::Publish { id, .. } | Self::Update { id, .. } => id,
        }
    }

    pub fn version(&self) -> u64 {
        match self {
            Self::Publish { version, .. } | Self::Update { version, .. } => *version,
        }
    }

    pub fn diagrams_digest(&self) -> Option<&str> {
        match self {
            Self::Publish { .. } => None,
            Self::Update {
                diagrams_digest, ..
            } => diagrams_digest.as_deref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoPlan {
    pub steps: Vec<AutoStep>,
    pub wait: Option<u64>,
}

/// Exact port of `planAuto()` in `src/host-services/sharing/auto.ts` without diagram changes.
pub fn plan_auto(
    artifacts: &[ArtifactBrief],
    pages: &[PublishedPage],
    auto: &AutoState,
    account_id: &str,
    now: u64,
) -> AutoPlan {
    let empty = HashMap::new();
    plan_auto_with_diagrams(artifacts, pages, auto, account_id, now, &empty)
}

/// Exact port of `planAuto()` in `src/host-services/sharing/auto.ts`, including
/// embedded diagram staleness triggers on unchanged artifact versions.
pub fn plan_auto_with_diagrams(
    artifacts: &[ArtifactBrief],
    pages: &[PublishedPage],
    auto: &AutoState,
    account_id: &str,
    now: u64,
    diagram_changes: &HashMap<String, StaleDiagramEntry>,
) -> AutoPlan {
    let by_id: HashMap<&str, &PublishedPage> = pages.iter().map(|p| (p.id.as_str(), p)).collect();
    let declined: HashSet<&str> = auto.declined.iter().map(String::as_str).collect();
    let mut due: Vec<(AutoStep, u64)> = Vec::new();
    let mut wait: Option<u64> = None;

    for artifact in artifacts {
        if artifact.deleted {
            continue;
        }
        if artifact
            .owner_account_id
            .as_deref()
            .is_some_and(|owner| owner != account_id)
        {
            continue;
        }
        let (step, changed_at) = if let Some(page) = by_id.get(artifact.id.as_str()) {
            if page.target != SharingTarget::Kettu || page.account_id != account_id {
                continue;
            }
            let diagram_change = page
                .diagrams_digest
                .as_deref()
                .and_then(|_| diagram_changes.get(&artifact.id));
            let diagrams_changed = diagram_change.is_some_and(|change| {
                page.diagrams_digest.as_deref() != Some(change.digest.as_str())
            });
            let version_changed = artifact.version > page.version;
            if !version_changed && !diagrams_changed {
                continue;
            }
            let step = AutoStep::Update {
                id: artifact.id.clone(),
                version: artifact.version,
                diagrams_digest: diagrams_changed.then(|| diagram_change.unwrap().digest.clone()),
            };
            let ts = match (version_changed, diagrams_changed) {
                (true, true) => artifact.updated_at.max(diagram_change.unwrap().changed_at),
                (false, true) => diagram_change.unwrap().changed_at,
                _ => artifact.updated_at,
            };
            (step, ts)
        } else {
            let Some(since) = auto.since else {
                continue;
            };
            if artifact.created_at < since || declined.contains(artifact.id.as_str()) {
                continue;
            }
            (
                AutoStep::Publish {
                    id: artifact.id.clone(),
                    version: artifact.version,
                },
                artifact.updated_at,
            )
        };
        let elapsed = now.saturating_sub(changed_at);
        if elapsed < AUTO_QUIET_MS {
            let left = AUTO_QUIET_MS - elapsed;
            wait = Some(match wait {
                Some(prev) => prev.min(left),
                None => left,
            });
            continue;
        }
        due.push((step, changed_at));
    }
    due.sort_by_key(|(_, ts)| *ts);
    AutoPlan {
        steps: due.into_iter().map(|(step, _)| step).collect(),
        wait,
    }
}

/// Returns `true` when an auto-update step must deploy due to changed embedded diagrams
/// even though the artifact version has not changed.
pub fn needs_diagram_update(page: &PublishedPage, step: &AutoStep) -> bool {
    let Some(step_digest) = step.diagrams_digest() else {
        return false;
    };
    let Some(page_digest) = page.diagrams_digest.as_deref() else {
        return false;
    };
    page_digest != step_digest
}

/// Injects the CSP and `noindex` meta tags at the exact HTML prolog insertion point,
/// matching `withMeta()` in `src/host-services/sharing/page.ts`.
pub fn with_meta(html: &str) -> String {
    let meta = format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{ARTIFACT_CSP}\"><meta name=\"robots\" content=\"noindex\">"
    );
    let at = insertion_point(html);
    let mut out = String::with_capacity(html.len() + meta.len());
    out.push_str(&html[..at]);
    out.push_str(&meta);
    out.push_str(&html[at..]);
    out
}

fn insertion_point(html: &str) -> usize {
    let bytes = html.as_bytes();
    let mut at = if html.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut point = at;
    loop {
        while at < html.len() {
            let ch = html[at..].chars().next().unwrap();
            if ch.is_whitespace() {
                at += ch.len_utf8();
            } else {
                break;
            }
        }
        if html[at..].starts_with("<!--") {
            let Some(rel) = html[at + 4..].find("-->") else {
                return point;
            };
            at += 4 + rel + 3;
            continue;
        }
        if html[at..].starts_with("<?") {
            let Some(rel) = html[at + 2..].find('>') else {
                return point;
            };
            at += 2 + rel + 1;
            continue;
        }
        if let Some((tag_name, end_idx)) = parse_prolog_tag(bytes, at) {
            at = end_idx;
            point = at;
            if tag_name.eq_ignore_ascii_case("head") {
                return point;
            }
            continue;
        }
        return point;
    }
}

fn parse_prolog_tag(bytes: &[u8], start: usize) -> Option<(&str, usize)> {
    if bytes.get(start) != Some(&b'<') {
        return None;
    }
    let rest = &bytes[start + 1..];
    let name_len = if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"!doctype") {
        8
    } else if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(b"html") {
        4
    } else if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(b"head") {
        4
    } else {
        return None;
    };
    let next = *rest.get(name_len)?;
    if !(next.is_ascii_whitespace() || next == b'/' || next == b'>') {
        return None;
    }
    let close_rel = rest[name_len..].iter().position(|&b| b == b'>')?;
    let name = std::str::from_utf8(&rest[..name_len]).ok()?;
    Some((name, start + 1 + name_len + close_rel + 1))
}

fn is_html_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm")
}

fn is_windows_reserved_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.split('.').next().unwrap_or("").trim_end_matches(' ');
    if matches!(
        stem,
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$" | "clock$"
    ) {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    if prefix == "com" || prefix == "lpt" {
        let rest: String = chars.collect();
        if rest.chars().count() == 1
            && let Some(c) = rest.chars().next()
        {
            return matches!(c, '1'..='9' | '\u{00b9}' | '\u{00b2}' | '\u{00b3}');
        }
    }
    false
}

/// Validates a relative artifact content path before reading or publishing,
/// rejecting traversal, `_kettu` prefix, control characters, and Windows reserved names.
pub fn validate_publish_artifact_path(path: &str) -> bool {
    if path.is_empty() || path.encode_utf16().count() > 512 || path.starts_with('/') {
        return false;
    }
    if path.starts_with(ARTIFACT_RESERVED) {
        return false;
    }
    for ch in path.chars() {
        let c = ch as u32;
        if c < 0x20 || c == 0x7f || matches!(ch, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            return false;
        }
    }
    for seg in path.split('/') {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.len() > 255
            || seg.encode_utf16().count() > 255
            || seg.ends_with('.')
            || seg.ends_with(' ')
            || is_windows_reserved_name(seg)
        {
            return false;
        }
    }
    true
}

fn nfc_lower(path: &str) -> String {
    path.nfc().collect::<String>().to_lowercase()
}

/// Reads all artifact briefs (including recently deleted) from `<profile>/state/threads.db`.
pub fn list_local_artifacts(profile: &Path) -> Option<Vec<ArtifactBrief>> {
    check_profile_dir(profile).ok()?;
    let state_dir = profile.join("state");
    let state_meta = fs::symlink_metadata(&state_dir).ok()?;
    if is_symlink_or_reparse(&state_meta) || !state_meta.is_dir() {
        return None;
    }
    let db_path = state_dir.join("threads.db");
    let db_meta = match fs::symlink_metadata(&db_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    if is_symlink_or_reparse(&db_meta) || !is_regular_single_link_file(&db_meta) {
        return None;
    }
    let conn = crate::desktop::read_database(&db_path).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS));
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .ok()?;
    if ver != THREAD_DB_SCHEMA_VERSION {
        return None;
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, head, created_at, updated_at, deleted_at, owner_account_id FROM artifacts",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .ok()?;
    let mut out = Vec::new();
    for r in rows {
        let Ok((id, head, created_at, updated_at, deleted_at, owner)) = r else {
            return None;
        };
        if !is_artifact_id(&id) || head < 1 || created_at < 0 || updated_at < 0 {
            continue;
        }
        out.push(ArtifactBrief {
            id,
            version: head as u64,
            created_at: created_at as u64,
            updated_at: updated_at as u64,
            deleted: deleted_at.is_some(),
            owner_account_id: owner,
        });
    }
    Some(out)
}

#[derive(Debug)]
pub enum LocalArtifactBundle {
    Ready {
        files: Vec<PageFile>,
        version: u64,
        owner_account_id: Option<String>,
        diagrams_digest: Option<String>,
    },
    NotFound,
    Unsupported,
}

#[derive(Default)]
pub struct ArtifactBundleContext<'a> {
    pub active_account_id: Option<&'a str>,
    pub locale: PublishLocale,
    pub viewer_assets: Option<&'a dyn ViewerAssetsProvider>,
    pub rasterize_diagram: Option<&'a dyn DiagramRasterizer>,
}

/// Reads and packages a local artifact version (web, canvas, or typed with optional
/// embedded diagrams) for publishing, matching `readPublishedFiles()` in
/// `src/host-services/sharing/content-files.ts`.
pub fn read_local_artifact_bundle(
    profile: &Path,
    artifact_id: &str,
    version: u64,
    ctx: &ArtifactBundleContext<'_>,
) -> Result<LocalArtifactBundle, SharingFailure> {
    if !is_artifact_id(artifact_id) || version < 1 {
        return Ok(LocalArtifactBundle::NotFound);
    }
    check_profile_dir(profile).map_err(|_| SharingFailure::Unavailable)?;
    let state_dir = profile.join("state");
    let state_meta = match fs::symlink_metadata(&state_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LocalArtifactBundle::NotFound);
        }
        Err(_) => return Err(SharingFailure::Unavailable),
    };
    if is_symlink_or_reparse(&state_meta) || !state_meta.is_dir() {
        return Err(SharingFailure::Unavailable);
    }
    let db_path = state_dir.join("threads.db");
    let db_meta = match fs::symlink_metadata(&db_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(LocalArtifactBundle::NotFound);
        }
        Err(_) => return Err(SharingFailure::Unavailable),
    };
    if is_symlink_or_reparse(&db_meta) || !is_regular_single_link_file(&db_meta) {
        return Err(SharingFailure::Unavailable);
    }
    let conn = crate::desktop::read_database(&db_path).map_err(|_| SharingFailure::Unavailable)?;
    let _ = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS));
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|_| SharingFailure::Unavailable)?;
    if ver != THREAD_DB_SCHEMA_VERSION {
        return Err(SharingFailure::Unavailable);
    }

    let art_row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT project, title, owner_account_id FROM artifacts WHERE id = ?",
            params![artifact_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|_| SharingFailure::Unavailable)?;
    let Some((project, title, owner_account_id)) = art_row else {
        return Ok(LocalArtifactBundle::NotFound);
    };
    if let Some(owner) = owner_account_id.as_deref()
        && ctx.active_account_id != Some(owner)
    {
        return Ok(LocalArtifactBundle::NotFound);
    }

    let exists: Option<i64> = conn
        .query_row(
            "SELECT n FROM artifact_versions WHERE artifact_id = ? AND n = ?",
            params![artifact_id, version as i64],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| SharingFailure::Unavailable)?;
    if exists.is_none() {
        return Ok(LocalArtifactBundle::NotFound);
    }

    let type_row: Option<(String, i64)> = conn
        .query_row(
            "SELECT type, format FROM artifact_types WHERE artifact_id = ? AND n = ?",
            params![artifact_id, version as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| SharingFailure::Unavailable)?;
    let type_info = match type_row {
        None => None,
        Some((raw_name, raw_format)) => {
            let name = ArtifactTypeName::parse(&raw_name).ok_or(SharingFailure::Failed)?;
            let format = u64::try_from(raw_format)
                .ok()
                .filter(|&f| f >= 1)
                .ok_or(SharingFailure::Failed)?;
            Some(ArtifactTypeInfo { name, format })
        }
    };

    let mut stmt = conn
        .prepare(
            "SELECT path, hash FROM artifact_files WHERE artifact_id = ? AND n = ? ORDER BY path",
        )
        .map_err(|_| SharingFailure::Unavailable)?;
    let rows = stmt
        .query_map(params![artifact_id, version as i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|_| SharingFailure::Unavailable)?;

    let mut entries = Vec::new();
    let mut seen_stored = HashSet::new();
    for r in rows {
        let (rel_path, hash) = r.map_err(|_| SharingFailure::Unavailable)?;
        if !validate_publish_artifact_path(&rel_path) {
            return Err(SharingFailure::Failed);
        }
        if !seen_stored.insert(nfc_lower(&rel_path)) {
            return Err(SharingFailure::Failed);
        }
        entries.push((rel_path, hash));
        if entries.len() > MAX_VERSION_FILES {
            return Err(SharingFailure::Failed);
        }
    }
    if entries.is_empty() {
        return Ok(LocalArtifactBundle::NotFound);
    }

    let artifacts_dir = profile.join("artifacts");
    let artifacts_meta =
        fs::symlink_metadata(&artifacts_dir).map_err(|_| SharingFailure::Failed)?;
    if is_symlink_or_reparse(&artifacts_meta) || !artifacts_meta.is_dir() {
        return Err(SharingFailure::Failed);
    }
    let content_dir = artifacts_dir.join("content");
    let content_meta = fs::symlink_metadata(&content_dir).map_err(|_| SharingFailure::Failed)?;
    if is_symlink_or_reparse(&content_meta) || !content_meta.is_dir() {
        return Err(SharingFailure::Failed);
    }
    let canonical_content = fs::canonicalize(&content_dir).map_err(|_| SharingFailure::Failed)?;

    let mut stored_files: Vec<(String, Vec<u8>)> = Vec::with_capacity(entries.len());
    for (rel_path, hash) in entries {
        if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(SharingFailure::Failed);
        }
        let disk_path = content_dir.join(&hash);
        let meta = fs::symlink_metadata(&disk_path).map_err(|_| SharingFailure::Failed)?;
        if is_symlink_or_reparse(&meta) || !is_regular_single_link_file(&meta) {
            return Err(SharingFailure::Failed);
        }
        if meta.len() as usize > MAX_PUBLISH_FILE_BYTES {
            return Err(SharingFailure::PageTooLarge);
        }
        let canonical_file = fs::canonicalize(&disk_path).map_err(|_| SharingFailure::Failed)?;
        if !canonical_file.starts_with(&canonical_content) {
            return Err(SharingFailure::Failed);
        }
        let mut raw = Vec::with_capacity(meta.len() as usize);
        File::open(&disk_path)
            .map_err(|_| SharingFailure::Failed)?
            .take((MAX_PUBLISH_FILE_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|_| SharingFailure::Failed)?;
        if raw.len() > MAX_PUBLISH_FILE_BYTES {
            return Err(SharingFailure::PageTooLarge);
        }
        stored_files.push((rel_path, raw));
    }

    let mut files: Vec<PageFile> = Vec::new();
    let mut diagrams_digest: Option<String> = None;

    if let Some(info) = type_info {
        let entry_path = info.name.content_entry();
        let entry_text = stored_files
            .iter()
            .find(|(p, _)| p == entry_path)
            .map(|(_, bytes)| String::from_utf8(bytes.clone()).map_err(|_| SharingFailure::Failed))
            .transpose()?;

        let languages = if info.name == ArtifactTypeName::Document {
            entry_text
                .as_deref()
                .map(fence_languages)
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        // Always require a valid viewer bundle for typed artifacts; never publish viewerless.
        files.extend(build_viewer_bundle(
            &info,
            version,
            ctx.locale,
            &languages,
            ctx.viewer_assets,
        )?);

        let existing_paths: HashSet<String> = stored_files.iter().map(|(p, _)| p.clone()).collect();
        let baked = if let Some(ref text) = entry_text {
            prepare_published_diagrams(
                profile,
                &conn,
                &project,
                ctx.active_account_id,
                info.name,
                text,
                &existing_paths,
                ctx.rasterize_diagram,
                ctx.locale,
            )?
        } else {
            None
        };
        if let Some(ref prepared) = baked
            && !prepared.diagrams_digest.is_empty()
        {
            diagrams_digest = Some(prepared.diagrams_digest.clone());
        }

        for (rel_path, raw) in stored_files {
            let bytes = if let Some(ref prepared) = baked
                && rel_path == prepared.entry_path
            {
                prepared.entry_bytes.clone()
            } else if is_html_path(&rel_path) {
                let text = String::from_utf8(raw).map_err(|_| SharingFailure::Failed)?;
                with_meta(&text).into_bytes()
            } else {
                raw
            };
            files.push(PageFile {
                path: rel_path,
                bytes,
            });
        }
        if let Some(prepared) = baked {
            files.extend(prepared.extra_files);
        }
    } else {
        let paths: Vec<String> = stored_files.iter().map(|(p, _)| p.clone()).collect();
        let stored_set: HashSet<&str> = paths.iter().map(String::as_str).collect();
        let canvas_export = if let Some((_, canvas_raw)) =
            stored_files.iter().find(|(p, _)| p == CANVAS_FILE)
        {
            let canvas_text =
                String::from_utf8(canvas_raw.clone()).map_err(|_| SharingFailure::Failed)?;
            let doc = parse_canvas_doc(&canvas_text).map_err(|_| SharingFailure::Failed)?;
            if doc
                .pages
                .iter()
                .any(|page| !stored_set.contains(page.file.as_str()))
            {
                return Err(SharingFailure::Failed);
            }
            let words = CanvasOverviewWords::for_locale(ctx.locale);
            plan_canvas_export(&doc, &paths, &title, &words).map_err(|_| SharingFailure::Failed)?
        } else {
            None
        };

        for (rel_path, raw) in stored_files {
            let out_path = if let Some(ref plan) = canvas_export
                && let Some(ref remapped) = plan.remapped_index_path
                && rel_path == ARTIFACT_ENTRY
            {
                remapped.clone()
            } else {
                rel_path
            };
            let bytes = if let Some(ref plan) = canvas_export
                && let Some(ref updated_canvas) = plan.canvas_json
                && out_path == CANVAS_FILE
            {
                updated_canvas.as_bytes().to_vec()
            } else if is_html_path(&out_path) {
                let text = String::from_utf8(raw).map_err(|_| SharingFailure::Failed)?;
                with_meta(&text).into_bytes()
            } else {
                raw
            };
            files.push(PageFile {
                path: out_path,
                bytes,
            });
        }
        if let Some(plan) = canvas_export {
            files.push(PageFile {
                path: ARTIFACT_ENTRY.to_owned(),
                bytes: with_meta(&plan.overview).into_bytes(),
            });
        }
    }

    // Final invariant verification: no duplicate/case-clashing output paths and bounded total bytes.
    let mut final_paths = HashSet::with_capacity(files.len());
    let mut total_bytes = 0usize;
    for file in &files {
        if !final_paths.insert(nfc_lower(&file.path)) {
            return Err(SharingFailure::Failed);
        }
        if file.bytes.len() > MAX_PUBLISH_FILE_BYTES {
            return Err(SharingFailure::PageTooLarge);
        }
        total_bytes = total_bytes.saturating_add(file.bytes.len());
        if total_bytes > MAX_PUBLISH_TOTAL_BYTES {
            return Err(SharingFailure::PageTooLarge);
        }
    }

    Ok(LocalArtifactBundle::Ready {
        files,
        version,
        owner_account_id,
        diagrams_digest,
    })
}

/// Compatibility wrapper reading a local artifact version with default context (no viewer
/// assets or diagram rasterizer hooks). Plain web and canvas artifacts succeed; typed
/// artifacts fail closed because no viewer bundle is configured.
pub fn read_local_web_artifact_bundle(
    profile: &Path,
    artifact_id: &str,
    version: u64,
) -> Result<LocalArtifactBundle, &'static str> {
    read_local_artifact_bundle(
        profile,
        artifact_id,
        version,
        &ArtifactBundleContext::default(),
    )
    .map_err(|failure| failure.as_str())
}

/// Claims Kettu account ownership on an unowned local artifact once published to Kettu.
pub fn claim_local_artifact_owner(profile: &Path, artifact_id: &str, account_id: &str) {
    if !is_artifact_id(artifact_id) || check_profile_dir(profile).is_err() {
        return;
    }
    let db_path = profile.join("state").join("threads.db");
    let Ok(meta) = fs::symlink_metadata(&db_path) else {
        return;
    };
    if is_symlink_or_reparse(&meta) || !is_regular_single_link_file(&meta) {
        return;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let Ok(conn) = Connection::open_with_flags(&db_path, flags) else {
        return;
    };
    let _ = conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS));
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;");
    let _ = conn.execute(
        "UPDATE artifacts SET owner_account_id = ? WHERE id = ? AND owner_account_id IS NULL",
        params![account_id, artifact_id],
    );
}
