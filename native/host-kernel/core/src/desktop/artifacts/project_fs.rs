use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use super::content::{has_kettu_diagram_refs, rewrite_inline_markdown_images};
use super::db;
use super::html::{count_pages, decode_text};
use super::office::{
    export_docx_bytes, export_pptx_bytes, export_xlsx_bytes, office_file_lost, office_summary,
    read_office_artifact,
};
use super::parse::safe_i64;
use super::sheet_csv::{
    csv_as, csv_office_summary, csv_over, csv_shape_of, export_sheet_csv, read_csv_workbook,
};
use super::state::{
    FileStamp, ProfileContext, clear_project_file_sync, is_symlink_or_reparse, load_project_files,
    now_ms, read_content_bytes, save_office_link, save_project_file_sync,
};
use super::types::*;
use super::validate::{parse_canvas_doc_validate, parse_deck_validate, parse_workbook_validate};

const FREE_NAMES: usize = 50;
const IMAGES_FOLDER_MAX_CHARS: usize = 64;
const MAX_IMPORT_WALK_ENTRIES: usize = 10_000;
const CANVAS_OVERVIEW_GENERATOR: &str =
    "<meta name=\"generator\" content=\"kettu-canvas-overview\">";

enum ProjectProbe {
    Missing,
    File(FileStamp),
    Directory,
}

fn stamp_from_meta(meta: &fs::Metadata) -> FileStamp {
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0);
    FileStamp {
        mtime,
        size: meta.len() as i64,
    }
}

fn same_stamp(kept: &FileStamp, now: Option<&FileStamp>) -> bool {
    now.is_some_and(|cur| cur.size == kept.size && (cur.mtime - kept.mtime).abs() < 1.0)
}

fn resolve_project_root(project_path: &str) -> Result<PathBuf, &'static str> {
    if project_path.is_empty() {
        return Err("project_unavailable");
    }
    let meta = fs::metadata(project_path).map_err(|_| "project_unavailable")?;
    if !meta.is_dir() {
        return Err("project_unavailable");
    }
    fs::canonicalize(project_path).map_err(|_| "project_unavailable")
}

fn split_safe_relative(relative: &str) -> Result<Vec<&str>, &'static str> {
    if relative.is_empty()
        || relative.contains('\0')
        || relative.contains('\\')
        || relative.starts_with('/')
    {
        return Err("invalid_path");
    }
    let mut segs = Vec::new();
    for seg in relative.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.eq_ignore_ascii_case(".git") {
            return Err("invalid_path");
        }
        segs.push(seg);
    }
    if segs.is_empty() {
        return Err("invalid_path");
    }
    Ok(segs)
}

fn probe_project_entry(
    root: &Path,
    relative: &str,
) -> Result<(PathBuf, ProjectProbe), &'static str> {
    let segs = split_safe_relative(relative)?;
    let mut cur = root.to_path_buf();
    for (idx, seg) in segs.iter().enumerate() {
        cur.push(seg);
        let is_last = idx + 1 == segs.len();
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err("invalid_path");
                }
                if !is_last {
                    if !meta.is_dir() {
                        return Err("invalid_path");
                    }
                } else if meta.is_dir() {
                    return Ok((cur, ProjectProbe::Directory));
                } else if meta.is_file() {
                    return Ok((cur, ProjectProbe::File(stamp_from_meta(&meta))));
                } else {
                    return Err("invalid_path");
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if !is_last {
                    for rest in &segs[idx + 1..] {
                        cur.push(rest);
                    }
                }
                return Ok((cur, ProjectProbe::Missing));
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Err("invalid_path")
}

fn project_stamp(root: &Path, relative: &str) -> Result<Option<FileStamp>, &'static str> {
    match probe_project_entry(root, relative)? {
        (_, ProjectProbe::Missing) => Ok(None),
        (_, ProjectProbe::File(stamp)) => Ok(Some(stamp)),
        (_, ProjectProbe::Directory) => Err("invalid_request"),
    }
}

fn path_taken_on_disk(root: &Path, relative: &str) -> Result<bool, &'static str> {
    match probe_project_entry(root, relative)? {
        (_, ProjectProbe::Missing) => Ok(false),
        (_, ProjectProbe::File(_) | ProjectProbe::Directory) => Ok(true),
    }
}

fn project_read_bytes(
    root: &Path,
    relative: &str,
    max_bytes: usize,
) -> Result<(Vec<u8>, FileStamp), &'static str> {
    let (path, probe) = probe_project_entry(root, relative)?;
    let ProjectProbe::File(stamp) = probe else {
        return Err(match probe {
            ProjectProbe::Missing => "not_found",
            ProjectProbe::Directory => "invalid_request",
            ProjectProbe::File(_) => unreachable!(),
        });
    };
    if stamp.size.max(0) as usize > max_bytes {
        return Err("text_too_long");
    }
    let mut file = File::open(&path).map_err(|_| "request_failed")?;
    let opened = file.metadata().map_err(|_| "request_failed")?;
    if !opened.is_file() || opened.len() > max_bytes as u64 {
        return Err("text_too_long");
    }
    let mut buf = Vec::with_capacity(opened.len() as usize);
    let mut limited = Read::by_ref(&mut file).take(max_bytes as u64 + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("text_too_long");
    }
    Ok((buf, stamp))
}

fn ensure_project_parent_dirs(root: &Path, segs: &[&str]) -> Result<PathBuf, &'static str> {
    let mut cur = root.to_path_buf();
    for seg in segs {
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                    return Err("invalid_path");
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                fs::create_dir(&cur).map_err(|_| "request_failed")?;
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Ok(cur)
}

fn rename_retry(from: &Path, to: &Path) -> Result<(), &'static str> {
    for attempt in 0..5 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < 4 && e.kind() == ErrorKind::PermissionDenied => {
                thread::sleep(Duration::from_millis(50 * (attempt as u64 + 1)));
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Err("request_failed")
}

fn project_write_bytes(
    root: &Path,
    relative: &str,
    bytes: &[u8],
    replace: bool,
    expected_stamp: Option<&FileStamp>,
) -> Result<FileStamp, &'static str> {
    let segs = split_safe_relative(relative)?;
    let (parent_segs, file_name) = segs.split_at(segs.len() - 1);
    let parent_dir = ensure_project_parent_dirs(root, parent_segs)?;
    let target = parent_dir.join(file_name[0]);

    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("invalid_path");
            }
            if meta.is_dir() {
                return Err("invalid_request");
            }
            if !replace {
                return Err("conflict");
            }
            if let Some(expected) = expected_stamp
                && !same_stamp(expected, Some(&stamp_from_meta(&meta)))
            {
                return Err("conflict");
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if expected_stamp.is_some() {
                return Err("conflict");
            }
        }
        Err(_) => return Err("request_failed"),
    }

    if !replace {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(|e| {
                if e.kind() == ErrorKind::AlreadyExists {
                    "conflict"
                } else {
                    "request_failed"
                }
            })?;
        if f.write_all(bytes).is_err() || f.sync_all().is_err() {
            drop(f);
            let _ = fs::remove_file(&target);
            return Err("request_failed");
        }
        let meta = f.metadata().map_err(|_| "request_failed")?;
        return Ok(stamp_from_meta(&meta));
    }

    let mut rand = [0u8; 4];
    getrandom::fill(&mut rand).map_err(|_| "request_failed")?;
    let suffix = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        rand[0], rand[1], rand[2], rand[3]
    );
    let mut temp_os = target.as_os_str().to_os_string();
    temp_os.push(format!(".{suffix}.tmp"));
    let temp = PathBuf::from(temp_os);

    let res = (|| -> Result<FileStamp, &'static str> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|_| "request_failed")?;
        f.write_all(bytes).map_err(|_| "request_failed")?;
        f.sync_all().map_err(|_| "request_failed")?;
        drop(f);
        if let Some(expected) = expected_stamp {
            let cur = project_stamp(root, relative)?;
            if !same_stamp(expected, cur.as_ref()) {
                return Err("conflict");
            }
        }
        rename_retry(&temp, &target)?;
        let meta = fs::symlink_metadata(&target).map_err(|_| "request_failed")?;
        Ok(stamp_from_meta(&meta))
    })();
    if res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    res
}

fn project_remove_file(root: &Path, relative: &str) {
    if let Ok((path, ProjectProbe::File(_))) = probe_project_entry(root, relative) {
        let _ = fs::remove_file(path);
    }
}

// ---------------------------------------------------------------------------
// saveToProject (document Markdown + document-scoped images/)
// ---------------------------------------------------------------------------

fn parent_folder_of(file: &str) -> &str {
    match file.rfind('/') {
        Some(idx) => &file[..idx],
        None => "",
    }
}

fn project_relative(folder: &str, local_path: &str) -> String {
    if folder.is_empty() {
        local_path.to_owned()
    } else {
        format!("{folder}/{local_path}")
    }
}

fn image_folder_name(file: &str) -> String {
    let base = match file.rfind('/') {
        Some(idx) => &file[idx + 1..],
        None => file,
    };
    let stem = match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base,
    };
    let mut cleaned = String::with_capacity(stem.len());
    let mut prev_dash = false;
    for ch in stem.chars() {
        let bad = ch.is_whitespace()
            || ch.is_control()
            || matches!(
                ch,
                '<' | '>'
                    | ':'
                    | '"'
                    | '/'
                    | '\\'
                    | '|'
                    | '?'
                    | '*'
                    | '%'
                    | '#'
                    | '('
                    | ')'
                    | '['
                    | ']'
            );
        if bad {
            if !prev_dash {
                cleaned.push('-');
                prev_dash = true;
            }
        } else {
            prev_dash = false;
            cleaned.push(ch);
        }
    }
    let trimmed = cleaned.trim_matches(['.', '-']);
    let capped: String = trimmed.chars().take(IMAGES_FOLDER_MAX_CHARS).collect();
    let capped = capped.trim_end_matches(['.', '-']);
    if capped.is_empty()
        || capped == "."
        || capped == ".."
        || capped.eq_ignore_ascii_case(".git")
        || is_windows_reserved_name(capped)
    {
        "document".to_owned()
    } else {
        capped.to_owned()
    }
}

fn mapped_picture_path(images_dir: &str, picture_path: &str) -> String {
    let rest = picture_path
        .strip_prefix(IMAGES_FOLDER)
        .unwrap_or(picture_path);
    format!("{images_dir}/{rest}")
}

fn nth_picture_path(file: &str, n: usize) -> String {
    if n <= 1 {
        return file.to_owned();
    }
    let (dir, base) = match file.rfind('/') {
        Some(idx) => (&file[..idx + 1], &file[idx + 1..]),
        None => ("", file),
    };
    match base.rfind('.') {
        Some(dot) if dot > 0 => format!("{dir}{}-{n}{}", &base[..dot], &base[dot..]),
        _ => format!("{dir}{base}-{n}"),
    }
}

struct WrittenPicture {
    relative: String,
    existed: bool,
    before_bytes: Option<Vec<u8>>,
    after_stamp: FileStamp,
}

fn rollback_pictures(root: &Path, written: &[WrittenPicture]) {
    for entry in written.iter().rev() {
        if entry.existed {
            continue;
        }
        if let Ok(cur) = project_stamp(root, &entry.relative)
            && same_stamp(&entry.after_stamp, cur.as_ref())
        {
            project_remove_file(root, &entry.relative);
        }
    }
    for entry in written.iter().rev() {
        if !entry.existed {
            continue;
        }
        if let Some(ref before) = entry.before_bytes {
            let _ = project_write_bytes(
                root,
                &entry.relative,
                before,
                true,
                Some(&entry.after_stamp),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_save_to_project(
    profile: &Path,
    conn: &Connection,
    ctx: &mut ProfileContext,
    projects: &[(String, String)],
    id: &str,
    version: i64,
    file: &str,
    sync: bool,
    replace: bool,
) -> Result<(String, bool), &'static str> {
    let head = db::get_found_version(
        conn,
        id,
        None,
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    if head.artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    let kind = classify_kind(
        head.type_info.as_ref().map(|t| t.name.as_str()),
        head.version.pages,
        head.files.iter().any(|f| f.path == CANVAS_FILE),
    );
    if kind != "document"
        || ctx.is_scratch(&head.artifact.project)
        || head.artifact.project.is_empty()
    {
        return Err("operation_restricted");
    }
    if !projects.iter().any(|(p, _)| p == &head.artifact.project) {
        return Err("project_unavailable");
    }

    let found = db::get_found_version(
        conn,
        id,
        Some(version),
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    if found.type_info.as_ref().map(|t| t.name.as_str()) != Some("document") {
        return Err("operation_restricted");
    }
    let entry = found
        .files
        .iter()
        .find(|f| f.path == DOCUMENT_ENTRY)
        .ok_or("request_failed")?;
    let doc_bytes = read_content_bytes(profile, &entry.hash, MAX_DISK_FILE_BYTES)?;
    let doc_text = String::from_utf8_lossy(&doc_bytes);
    if has_kettu_diagram_refs(&doc_text) {
        return Err("operation_restricted");
    }

    let root = resolve_project_root(&found.artifact.project)?;
    let folder = parent_folder_of(file);

    // Verify Markdown target before touching any picture.
    let existing_md = project_stamp(&root, file)?;
    if !replace && existing_md.is_some() {
        return Err("conflict");
    }

    let mut pictures: Vec<(String, Vec<u8>)> = Vec::new();
    for f in &found.files {
        if is_image_path(&f.path) {
            let bytes = read_content_bytes(profile, &f.hash, MAX_DISK_FILE_BYTES)?;
            pictures.push((f.path.clone(), bytes));
        }
    }

    let existing_sync = ctx.project_files.synced_entry_raw(id);
    let same_synced = existing_sync
        .and_then(|e| e.get("path").and_then(Value::as_str))
        .is_some_and(|p| normalize_project_file(p) == file);
    let known_images_dir = if same_synced {
        existing_sync
            .and_then(|e| e.get("imagesDir").and_then(Value::as_str))
            .map(ToOwned::to_owned)
    } else {
        None
    };
    let owned_pictures: HashMap<String, String> = if same_synced {
        existing_sync
            .and_then(|e| e.get("pictures").and_then(Value::as_object))
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        HashMap::new()
    };

    let (md_stamp, saved_images_dir, saved_pictures) = if pictures.is_empty() {
        let stamp = project_write_bytes(&root, file, &doc_bytes, replace, None)?;
        (
            stamp,
            known_images_dir,
            if owned_pictures.is_empty() {
                None
            } else {
                Some(owned_pictures)
            },
        )
    } else {
        let allow_existing_images = replace && !same_synced;
        let can_reuse_disk_dir = allow_existing_images && existing_md.is_some();

        let images_dir = if let Some(known) = known_images_dir.clone() {
            known
        } else {
            let base = image_folder_name(file);
            let mut chosen = None;
            for n in 1..=FREE_NAMES {
                let candidate = if n == 1 {
                    format!("{IMAGES_FOLDER}{base}")
                } else {
                    format!("{IMAGES_FOLDER}{base}-{n}")
                };
                let claimed = ctx.project_files.is_images_dir_claimed_by_other(
                    id,
                    folder,
                    file,
                    &candidate,
                    |other_path| project_stamp(&root, other_path).ok().flatten().is_some(),
                );
                if claimed {
                    continue;
                }
                if !can_reuse_disk_dir {
                    if path_taken_on_disk(&root, &project_relative(folder, &candidate))? {
                        continue;
                    }
                    let mut pic_exists = false;
                    for (pp, _) in &pictures {
                        let mapped = mapped_picture_path(&candidate, pp);
                        if path_taken_on_disk(&root, &project_relative(folder, &mapped))? {
                            pic_exists = true;
                            break;
                        }
                    }
                    if pic_exists {
                        continue;
                    }
                }
                chosen = Some(candidate);
                break;
            }
            chosen.ok_or("conflict")?
        };

        let prefix = format!("{images_dir}/");
        let allow_unowned_replace = known_images_dir.is_none() && can_reuse_disk_dir;
        let mut used_targets_lower: HashSet<String> = owned_pictures
            .values()
            .filter(|t| t.starts_with(&prefix))
            .map(|t| t.to_lowercase())
            .collect();

        let mut planned: Vec<(usize, String, String, bool)> = Vec::with_capacity(pictures.len());
        let mut pending: Vec<(usize, String)> = Vec::new();
        for (idx, (src_path, _)) in pictures.iter().enumerate() {
            if let Some(owned_t) = owned_pictures.get(src_path)
                && owned_t.starts_with(&prefix)
            {
                planned.push((idx, owned_t.clone(), owned_t.clone(), true));
                continue;
            }
            let base_t = mapped_picture_path(&images_dir, src_path);
            if allow_unowned_replace {
                used_targets_lower.insert(base_t.to_lowercase());
                planned.push((idx, base_t.clone(), base_t, true));
            } else {
                pending.push((idx, base_t));
            }
        }
        let mut colliding = Vec::new();
        for (idx, base_t) in pending {
            let key = base_t.to_lowercase();
            if !used_targets_lower.contains(&key)
                && !path_taken_on_disk(&root, &project_relative(folder, &base_t))?
            {
                used_targets_lower.insert(key);
                planned.push((idx, base_t.clone(), base_t, false));
            } else {
                colliding.push((idx, base_t));
            }
        }
        for (idx, base_t) in colliding {
            let mut picked = None;
            for n in 2..=FREE_NAMES {
                let cand = nth_picture_path(&base_t, n);
                let key = cand.to_lowercase();
                if used_targets_lower.contains(&key) {
                    continue;
                }
                if path_taken_on_disk(&root, &project_relative(folder, &cand))? {
                    continue;
                }
                used_targets_lower.insert(key);
                picked = Some(cand);
                break;
            }
            let target = picked.ok_or("conflict")?;
            planned.push((idx, base_t, target, false));
        }

        let mut written_pictures: Vec<WrittenPicture> = Vec::new();
        let mut targets: HashMap<String, String> = HashMap::new();
        let write_result = (|| -> Result<FileStamp, &'static str> {
            for (idx, base_t, mut target, allow_replace) in planned {
                let (ref src_path, ref pic_bytes) = pictures[idx];
                if allow_replace {
                    let rel = project_relative(folder, &target);
                    let before_stamp = project_stamp(&root, &rel)?;
                    let before_bytes = if let Some(ref bs) = before_stamp {
                        project_read_bytes(&root, &rel, MAX_DISK_FILE_BYTES)
                            .ok()
                            .filter(|(b, _)| b.len() as i64 == bs.size)
                            .map(|(b, _)| b)
                    } else {
                        None
                    };
                    let after_stamp = project_write_bytes(&root, &rel, pic_bytes, true, None)?;
                    written_pictures.push(WrittenPicture {
                        relative: rel,
                        existed: before_stamp.is_some(),
                        before_bytes,
                        after_stamp,
                    });
                    targets.insert(src_path.clone(), target);
                } else {
                    let mut next_try = 2usize;
                    loop {
                        let rel = project_relative(folder, &target);
                        match project_write_bytes(&root, &rel, pic_bytes, false, None) {
                            Ok(after_stamp) => {
                                written_pictures.push(WrittenPicture {
                                    relative: rel,
                                    existed: false,
                                    before_bytes: None,
                                    after_stamp,
                                });
                                targets.insert(src_path.clone(), target);
                                break;
                            }
                            Err("conflict") => {
                                let mut next_target = None;
                                for n in next_try..=FREE_NAMES {
                                    let cand = nth_picture_path(&base_t, n);
                                    let key = cand.to_lowercase();
                                    if used_targets_lower.contains(&key) {
                                        continue;
                                    }
                                    if path_taken_on_disk(&root, &project_relative(folder, &cand))?
                                    {
                                        continue;
                                    }
                                    used_targets_lower.insert(key);
                                    next_try = n + 1;
                                    next_target = Some(cand);
                                    break;
                                }
                                target = next_target.ok_or("conflict")?;
                            }
                            Err(e) => return Err(e),
                        }
                    }
                }
            }
            let rewritten = rewrite_inline_markdown_images(&doc_text, &targets);
            let md_bytes = if rewritten.as_str() == doc_text.as_ref() {
                doc_bytes.as_slice()
            } else {
                rewritten.as_bytes()
            };
            project_write_bytes(&root, file, md_bytes, replace, None)
        })();

        let stamp = match write_result {
            Ok(s) => s,
            Err(e) => {
                rollback_pictures(&root, &written_pictures);
                return Err(e);
            }
        };

        let mut next_pics = HashMap::new();
        for (src, dst) in &owned_pictures {
            if dst.starts_with(&prefix) {
                next_pics.insert(src.clone(), dst.clone());
            }
        }
        for (src, dst) in targets {
            next_pics.insert(src, dst);
        }
        (
            stamp,
            Some(images_dir),
            if next_pics.is_empty() {
                None
            } else {
                Some(next_pics)
            },
        )
    };

    let changed = if sync {
        save_project_file_sync(
            profile,
            id,
            file,
            now_ms(),
            saved_images_dir.as_deref(),
            &md_stamp,
            saved_pictures.as_ref(),
        )?
    } else {
        clear_project_file_sync(profile, id)?
    };
    ctx.project_files = load_project_files(profile)?;
    Ok((file.to_owned(), changed))
}

/// Synchronizes a newly committed version to an actively synced project Markdown or Office file,
/// stopping sync and returning a `syncStopped` event if the file changed externally on disk.
pub(crate) fn sync_after_write(
    profile: &Path,
    conn: &Connection,
    ctx: &mut ProfileContext,
    projects: &[(String, String)],
    id: &str,
    version: i64,
) -> Option<Value> {
    if let Some(synced_path) = ctx.project_files.synced.get(id).cloned() {
        let expected_stamp = ctx
            .project_files
            .synced_entry_raw(id)
            .and_then(|e| e.get("stamp"))
            .and_then(Value::as_object)
            .and_then(|s| {
                let mtime = s
                    .get("mtime")
                    .and_then(Value::as_f64)
                    .filter(|m| m.is_finite() && *m >= 0.0)?;
                let size = s.get("size").and_then(safe_i64).filter(|&n| n >= 0)?;
                Some(FileStamp { mtime, size })
            });
        if let Some(ref exp) = expected_stamp
            && let Ok(art) =
                db::get_artifact_record(conn, id, ctx.account_id.as_deref(), &ctx.legacy_owners)
            && let Ok(root) = resolve_project_root(&art.project)
        {
            let cur = project_stamp(&root, &synced_path).ok().flatten();
            if !same_stamp(exp, cur.as_ref()) {
                let _ = clear_project_file_sync(profile, id);
                if let Ok(reloaded) = load_project_files(profile) {
                    ctx.project_files = reloaded;
                }
                return Some(json!({
                    "event": "syncStopped",
                    "id": id,
                    "path": sanitize_line(&synced_path, 260),
                }));
            }
        }
        let _ = handle_save_to_project(
            profile,
            conn,
            ctx,
            projects,
            id,
            version,
            &synced_path,
            true,
            true,
        );
        return None;
    }

    let office_sync_path = ctx
        .project_files
        .office
        .get(id)
        .filter(|v| v.get("sync").and_then(Value::as_bool) == Some(true))
        .and_then(|v| v.get("path"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    if let Some(office_path) = office_sync_path {
        match handle_save_back(profile, conn, ctx, projects, id, version, None, None, false) {
            Ok(_) => {}
            Err("conflict") => {
                if let Some(Value::Object(mut link)) =
                    ctx.project_files.office_link_raw(id).cloned()
                {
                    link.insert("sync".into(), json!(false));
                    link.insert("stopped".into(), json!("changed"));
                    let _ = save_office_link(profile, id, Value::Object(link));
                    if let Ok(reloaded) = load_project_files(profile) {
                        ctx.project_files = reloaded;
                    }
                }
                return Some(json!({
                    "event": "syncStopped",
                    "id": id,
                    "path": sanitize_line(&office_path, 260),
                }));
            }
            Err("invalid_request") => {
                if let Some(Value::Object(mut link)) =
                    ctx.project_files.office_link_raw(id).cloned()
                {
                    link.insert("sync".into(), json!(false));
                    let _ = save_office_link(profile, id, Value::Object(link));
                    if let Ok(reloaded) = load_project_files(profile) {
                        ctx.project_files = reloaded;
                    }
                }
                return Some(json!({
                    "event": "syncStopped",
                    "id": id,
                    "path": sanitize_line(&office_path, 260),
                }));
            }
            Err(_) => {}
        }
    }
    None
}

// ---------------------------------------------------------------------------
// import (local HTML/text files, CSV -> sheet, and multi-file/canvas folders)
// ---------------------------------------------------------------------------

fn clip_codepoints(s: &str, max: usize) -> String {
    s.chars().take(max).collect::<String>().trim().to_owned()
}

fn html_page_title(html: &str) -> String {
    let Ok(re) = regex::Regex::new(r"(?is)<title(?:\s[^>]*)?>([\s\S]*?)</title\s*>") else {
        return String::new();
    };
    let Some(cap) = re.captures(html) else {
        return String::new();
    };
    let raw = cap.get(1).map(|m| m.as_str()).unwrap_or("");
    let decoded = decode_text(raw);
    let mut out = String::with_capacity(decoded.len());
    let mut in_ws = false;
    for ch in decoded.chars() {
        if ch.is_whitespace() {
            if !in_ws && !out.is_empty() {
                out.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

fn import_title(html: &str, fallback_name: &str) -> String {
    let named = clip_codepoints(&html_page_title(html), ARTIFACT_TITLE_CHARS);
    if !named.is_empty() {
        return named;
    }
    let mut collapsed = String::with_capacity(fallback_name.len());
    let mut in_ws = false;
    for ch in fallback_name.chars() {
        if ch.is_whitespace() {
            if !in_ws && !collapsed.is_empty() {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            collapsed.push(ch);
        }
    }
    let base = clip_codepoints(collapsed.trim(), ARTIFACT_TITLE_CHARS);
    if base.is_empty() {
        "Untitled".to_owned()
    } else {
        base
    }
}

fn decode_utf8_strict(bytes: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(bytes).ok()?;
    Some(s.strip_prefix('\u{feff}').unwrap_or(s).to_owned())
}

fn path_stem_and_ext(p: &Path) -> (String, String, String) {
    let base = p
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_owned();
    let ext = p
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    (base, stem, ext)
}

fn read_regular_bounded(path: &Path, max_bytes: usize) -> Result<Vec<u8>, &'static str> {
    let meta = fs::metadata(path).map_err(|_| "unreadable")?;
    if !meta.is_file() {
        return Err("unreadable");
    }
    if meta.len() > max_bytes as u64 {
        return Err("too_large");
    }
    let mut file = File::open(path).map_err(|_| "unreadable")?;
    let opened = file.metadata().map_err(|_| "unreadable")?;
    if !opened.is_file() {
        return Err("unreadable");
    }
    if opened.len() > max_bytes as u64 {
        return Err("too_large");
    }
    let mut buf = Vec::with_capacity(opened.len() as usize);
    let mut limited = Read::by_ref(&mut file).take(max_bytes as u64 + 1);
    limited.read_to_end(&mut buf).map_err(|_| "unreadable")?;
    if buf.len() > max_bytes {
        return Err("too_large");
    }
    Ok(buf)
}

struct ImportPayload {
    files: Vec<(String, Vec<u8>)>,
    title: String,
    pages: i64,
    type_info: Option<ArtifactTypeInfo>,
    note: Option<String>,
}

fn walk_import_folder(
    dir: &Path,
    prefix: &str,
    entries: &mut usize,
    found: &mut Vec<(String, PathBuf)>,
) -> Result<(), &'static str> {
    if utf16_len(prefix) > 512 {
        return Err("bad_name");
    }
    let read_dir = fs::read_dir(dir).map_err(|_| "unreadable")?;
    let mut items: Vec<(String, PathBuf, fs::FileType)> = Vec::new();
    for entry_res in read_dir {
        let entry = entry_res.map_err(|_| "unreadable")?;
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            return Err("bad_name");
        };
        if name.starts_with('.') {
            continue;
        }
        let ft = entry.file_type().map_err(|_| "unreadable")?;
        items.push((name, entry.path(), ft));
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, path, ft) in items {
        *entries += 1;
        if *entries > MAX_IMPORT_WALK_ENTRIES {
            return Err("too_many");
        }
        if ft.is_symlink() {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path)
            && is_symlink_or_reparse(&meta)
        {
            continue;
        }
        let rel = format!("{prefix}{name}");
        if ft.is_dir() {
            walk_import_folder(&path, &format!("{rel}/"), entries, found)?;
        } else if ft.is_file() {
            if new_artifact_path_problem(&rel).is_some() {
                return Err("bad_name");
            }
            if found.len() > VERSION_FILES {
                return Err("too_many");
            }
            found.push((rel, path));
        }
    }
    Ok(())
}

fn read_import_folder(root: &Path) -> Result<ImportPayload, &'static str> {
    let mut entries = 0usize;
    let mut listed: Vec<(String, PathBuf)> = Vec::new();
    walk_import_folder(root, "", &mut entries, &mut listed)?;

    let all_paths: Vec<String> = listed.iter().map(|(p, _)| p.clone()).collect();
    if has_case_clash(&all_paths) {
        return Err("bad_name");
    }
    if !listed
        .iter()
        .any(|(p, _)| p == ARTIFACT_ENTRY || p == CANVAS_FILE)
    {
        return Err("no_index");
    }

    let mut files: Vec<(String, Vec<u8>)> = Vec::with_capacity(listed.len());
    let mut total = 0usize;
    let mut index_html = String::new();
    for (rel, path) in listed {
        let bytes = read_regular_bounded(&path, MAX_DISK_FILE_BYTES)?;
        total = total.saturating_add(bytes.len());
        if total > MAX_VERSION_BYTES {
            return Err("too_large");
        }
        if is_html_path(&rel) {
            let decoded = decode_utf8_strict(&bytes).ok_or("not_utf8")?;
            if rel == ARTIFACT_ENTRY {
                index_html = decoded;
            }
        }
        files.push((rel, bytes));
    }

    let folder_name = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled");
    let title = import_title(&index_html, folder_name);

    let has_canvas = files.iter().any(|(p, _)| p == CANVAS_FILE);
    if !has_canvas {
        if files.len() > VERSION_FILES {
            return Err("too_many");
        }
        return Ok(ImportPayload {
            pages: count_pages(&index_html),
            files,
            title,
            type_info: None,
            note: None,
        });
    }

    let kept: Vec<(String, Vec<u8>)> = if index_html.contains(CANVAS_OVERVIEW_GENERATOR) {
        files
            .into_iter()
            .filter(|(p, _)| p != ARTIFACT_ENTRY)
            .collect()
    } else {
        files
    };
    if kept.len() > VERSION_FILES {
        return Err("too_many");
    }
    let canvas_bytes = kept
        .iter()
        .find(|(p, _)| p == CANVAS_FILE)
        .map(|(_, b)| b.as_slice())
        .ok_or("bad_canvas")?;
    let canvas_text = decode_utf8_strict(canvas_bytes).unwrap_or_default();
    let avail: HashSet<String> = kept.iter().map(|(p, _)| p.clone()).collect();
    let pages = parse_canvas_doc_validate(&canvas_text, &avail)? as i64;
    Ok(ImportPayload {
        files: kept,
        title,
        pages,
        type_info: None,
        note: None,
    })
}

fn read_import_source(chosen: &str) -> Result<ImportPayload, &'static str> {
    let path = Path::new(chosen);
    let info = fs::metadata(path).map_err(|_| "unreadable")?;
    if info.is_dir() {
        return read_import_folder(path);
    }
    if !info.is_file() {
        return Err("unreadable");
    }
    if info.len() > MAX_DISK_FILE_BYTES as u64 {
        return Err("too_large");
    }
    let (base, stem, ext) = path_stem_and_ext(path);
    let bytes = read_regular_bounded(path, MAX_DISK_FILE_BYTES)?;
    if ext == "xlsx" || ext == "pptx" {
        let converted =
            read_office_artifact(&base, &ext, &bytes).map_err(|e| e.into_import_err())?;
        return Ok(ImportPayload {
            files: converted.files,
            title: import_title("", &stem),
            pages: converted.pages,
            type_info: Some(ArtifactTypeInfo {
                name: converted.type_name.to_owned(),
                format: 1,
            }),
            note: converted.import_note,
        });
    }
    if ext == "csv" {
        let csv_text = decode_utf8_strict(&bytes).ok_or("not_utf8")?;
        let (book, lost) = read_csv_workbook(&csv_text, &stem);
        let written = format!(
            "{}\n",
            serde_json::to_string_pretty(&book).map_err(|_| "unreadable")?
        );
        if parse_workbook_validate(&written).is_err() {
            return Err("unreadable");
        }
        let data = written.into_bytes();
        if data.len() > MAX_DISK_FILE_BYTES {
            return Err("too_large");
        }
        let dropped: usize = lost.iter().map(|(_, c)| *c).sum();
        let note = if dropped > 0 {
            Some(clip_codepoints(
                &format!("Imported from {base} · {dropped} left out"),
                200,
            ))
        } else {
            None
        };
        return Ok(ImportPayload {
            files: vec![(SHEET_ENTRY.to_owned(), data)],
            title: import_title("", &stem),
            pages: 1,
            type_info: Some(ArtifactTypeInfo {
                name: "sheet".to_owned(),
                format: 1,
            }),
            note,
        });
    }

    let html = decode_utf8_strict(&bytes).ok_or("not_utf8")?;
    Ok(ImportPayload {
        pages: count_pages(&html),
        title: import_title(&html, &stem),
        files: vec![(ARTIFACT_ENTRY.to_owned(), bytes)],
        type_info: None,
        note: None,
    })
}

// Validate the source and converter before publishing a new profile database.
fn store_for_create<'a>(
    profile: &Path,
    db: &'a mut Option<Connection>,
) -> Result<&'a mut Connection, &'static str> {
    if db.is_none() {
        crate::desktop::threads::create_if_missing(profile)?;
        *db = Some(db::open_write(profile)?);
    }
    db.as_mut().ok_or("request_failed")
}

pub(crate) fn handle_import(
    profile: &Path,
    conn: &mut Option<Connection>,
    ctx: &ProfileContext,
    chosen_path: &str,
    project: Option<&str>,
) -> Result<(Value, bool), &'static str> {
    let target_project = match project {
        Some(p) => {
            if resolve_project_root(p).is_err() {
                return Ok((
                    json!({
                        "action": "import",
                        "status": "failed",
                        "reason": "unavailable",
                    }),
                    false,
                ));
            }
            Some(p.to_owned())
        }
        None => None,
    };

    let payload = match read_import_source(chosen_path) {
        Ok(p) => p,
        Err(reason) => {
            return Ok((
                json!({
                    "action": "import",
                    "status": "failed",
                    "reason": reason,
                }),
                false,
            ));
        }
    };

    let conn = store_for_create(profile, conn)?;
    let at = now_ms();
    let (folder, created_scratch) = match target_project {
        Some(p) => (p, None),
        None => {
            let (dir, created) = ctx.create_scratch_dir(profile, at)?;
            (dir.to_string_lossy().into_owned(), created.then_some(dir))
        }
    };
    let id = match new_artifact_id(at) {
        Ok(id) => id,
        Err(e) => {
            if let Some(dir) = created_scratch {
                let _ = fs::remove_dir(dir);
            }
            return Err(e);
        }
    };
    if let Err(e) = db::create_artifact(
        conn,
        profile,
        &id,
        &folder,
        NO_SESSION,
        &payload.title,
        &payload.files,
        payload.pages,
        payload.note.as_deref(),
        payload.type_info.as_ref(),
        at,
        ctx.account_id.as_deref(),
    ) {
        if let Some(dir) = created_scratch {
            let _ = fs::remove_dir(dir);
        }
        return Err(e);
    }
    Ok((
        json!({
            "action": "import",
            "status": "imported",
            "id": id,
        }),
        true,
    ))
}

// ---------------------------------------------------------------------------
// Office routes (CSV, XLSX, PPTX, DOCX: officeSummary, openOfficeFile, saveBack)
// ---------------------------------------------------------------------------

fn office_extension_lower(rel_path: &str) -> String {
    match rel_path.rfind('.') {
        Some(dot) => rel_path[dot + 1..].to_ascii_lowercase(),
        None => String::new(),
    }
}

pub(crate) fn handle_office_summary(
    project_path: &str,
    rel_path: &str,
) -> Result<Value, &'static str> {
    let ext = office_extension_lower(rel_path);
    let root = resolve_project_root(project_path)?;
    let (bytes, _) = project_read_bytes(&root, rel_path, MAX_DISK_FILE_BYTES)?;
    if ext == "csv" {
        let csv_text = decode_utf8_strict(&bytes).ok_or("invalid_request")?;
        let stem = Path::new(rel_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Sheet");
        let (book, _lost) = read_csv_workbook(&csv_text, stem);
        let written = format!(
            "{}\n",
            serde_json::to_string_pretty(&book).map_err(|_| "request_failed")?
        );
        if parse_workbook_validate(&written).is_err() || written.len() > MAX_DISK_FILE_BYTES {
            return Err("invalid_request");
        }
        let (rows, columns) = csv_office_summary(&book);
        return Ok(json!({
            "action": "officeSummary",
            "projectPath": project_path,
            "path": rel_path,
            "summary": {
                "format": "csv",
                "rows": rows,
                "columns": columns,
            }
        }));
    }
    if matches!(ext.as_str(), "docx" | "pptx" | "xlsx") {
        let summary = office_summary(rel_path, &bytes).map_err(|e| e.into_summary_err())?;
        return Ok(json!({
            "action": "officeSummary",
            "projectPath": project_path,
            "path": rel_path,
            "summary": summary,
        }));
    }
    Err("invalid_request")
}

pub(crate) fn handle_open_office_file(
    profile: &Path,
    conn: &mut Option<Connection>,
    ctx: &mut ProfileContext,
    project_path: &str,
    rel_path: &str,
    sync: bool,
) -> Result<String, &'static str> {
    let ext = office_extension_lower(rel_path);
    if !matches!(ext.as_str(), "csv" | "docx" | "pptx" | "xlsx") {
        return Err("invalid_request");
    }
    let root = resolve_project_root(project_path)?;
    let (bytes, stamp) = project_read_bytes(&root, rel_path, MAX_DISK_FILE_BYTES)?;
    let (base, stem, _) = path_stem_and_ext(Path::new(rel_path));

    let (files, pages, type_name, note, lost, csv_shape) = if ext == "csv" {
        let csv_text = decode_utf8_strict(&bytes).ok_or("invalid_request")?;
        let (book, lost) = read_csv_workbook(&csv_text, &stem);
        let written = format!(
            "{}\n",
            serde_json::to_string_pretty(&book).map_err(|_| "request_failed")?
        );
        if parse_workbook_validate(&written).is_err() {
            return Err("invalid_request");
        }
        let data = written.into_bytes();
        if data.len() > MAX_DISK_FILE_BYTES {
            return Err("invalid_request");
        }
        let (bom, crlf) = csv_shape_of(&bytes);
        let dropped: usize = lost.iter().map(|(_, c)| *c).sum();
        let note = if dropped > 0 {
            clip_codepoints(&format!("Imported from {base} · {dropped} left out"), 200)
        } else {
            clip_codepoints(&format!("Imported from {base}"), 200)
        };
        (
            vec![(SHEET_ENTRY.to_owned(), data)],
            1i64,
            "sheet",
            note,
            lost,
            Some((bom, crlf)),
        )
    } else {
        let converted = read_office_artifact(&base, &ext, &bytes).map_err(|e| e.into_open_err())?;
        (
            converted.files,
            converted.pages,
            converted.type_name,
            converted.open_note,
            converted.lost,
            None,
        )
    };

    let at = now_ms();
    let id = new_artifact_id(at)?;
    let type_info = ArtifactTypeInfo {
        name: type_name.to_owned(),
        format: 1,
    };
    let conn = store_for_create(profile, conn)?;
    db::create_artifact(
        conn,
        profile,
        &id,
        project_path,
        NO_SESSION,
        &import_title("", &stem),
        &files,
        pages,
        Some(&note),
        Some(&type_info),
        at,
        ctx.account_id.as_deref(),
    )?;

    let lost_json: Vec<Value> = lost
        .iter()
        .map(|(kind, count)| json!({ "kind": kind, "count": count }))
        .collect();
    let mut link = Map::new();
    link.insert("path".into(), json!(rel_path));
    link.insert("format".into(), json!(ext));
    link.insert("at".into(), json!(at));
    link.insert("sync".into(), json!(sync && lost.is_empty()));
    link.insert("ask".into(), json!(true));
    link.insert("lost".into(), Value::Array(lost_json));
    link.insert("hides".into(), json!(true));
    if let Some((bom, crlf)) = csv_shape {
        link.insert("csv".into(), json!({ "bom": bom, "crlf": crlf }));
    }
    link.insert("stamp".into(), stamp.to_json());
    save_office_link(profile, &id, Value::Object(link))?;
    ctx.project_files = load_project_files(profile)?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_save_back(
    profile: &Path,
    conn: &Connection,
    ctx: &mut ProfileContext,
    projects: &[(String, String)],
    id: &str,
    version: i64,
    sync_opt: Option<bool>,
    ask_opt: Option<bool>,
    replace: bool,
) -> Result<String, &'static str> {
    let artifact =
        db::get_artifact_record(conn, id, ctx.account_id.as_deref(), &ctx.legacy_owners)?;
    if artifact.deleted_at.is_some() {
        return Err("conflict");
    }
    if ctx.is_scratch(&artifact.project)
        || artifact.project.is_empty()
        || !ctx.project_files.office.contains_key(id)
    {
        return Err("operation_restricted");
    }
    if !projects.iter().any(|(p, _)| p == &artifact.project) {
        return Err("project_unavailable");
    }

    let raw_link = ctx
        .project_files
        .office_link_raw(id)
        .and_then(Value::as_object)
        .ok_or("operation_restricted")?
        .clone();
    let format = raw_link
        .get("format")
        .and_then(Value::as_str)
        .ok_or("request_failed")?;
    let expected_type = match format {
        "csv" | "xlsx" => "sheet",
        "pptx" => "slides",
        "docx" => "document",
        _ => return Err("request_failed"),
    };
    let rel_path = normalize_project_file(
        raw_link
            .get("path")
            .and_then(Value::as_str)
            .ok_or("request_failed")?,
    );
    let found = db::get_found_version(
        conn,
        id,
        Some(version),
        ctx.account_id.as_deref(),
        &ctx.legacy_owners,
    )?;
    if found.type_info.as_ref().map(|t| t.name.as_str()) != Some(expected_type) {
        return Err("invalid_request");
    }

    let title = {
        let t = found.artifact.title.trim();
        if t.is_empty() { "Untitled artifact" } else { t }
    };
    let root = resolve_project_root(&found.artifact.project)?;

    // Check recorded or freshly computed losses before touching the target file.
    let mut updated_link = raw_link.clone();
    let existing_lost = updated_link.get("lost").and_then(Value::as_array);
    let before_hides =
        format == "xlsx" && updated_link.get("hides").and_then(Value::as_bool) != Some(true);
    let mut freshly_computed_lost: Option<Vec<(String, usize)>> = None;
    let lost_non_empty = if let Some(arr) = existing_lost
        && !before_hides
    {
        !arr.is_empty()
    } else if matches!(format, "csv" | "xlsx") && project_stamp(&root, &rel_path)?.is_some() {
        let (disk_bytes, _) = project_read_bytes(&root, &rel_path, MAX_DISK_FILE_BYTES)?;
        let computed_lost = if format == "csv" {
            let disk_text = decode_utf8_strict(&disk_bytes).ok_or("invalid_request")?;
            read_csv_workbook(&disk_text, "Sheet1").1
        } else {
            office_file_lost(format, &disk_bytes, before_hides)
                .map_err(|e| e.into_save_back_err())?
        };
        let non_empty = !computed_lost.is_empty();
        freshly_computed_lost = Some(computed_lost);
        non_empty
    } else {
        false
    };
    if lost_non_empty {
        if let Some(ref computed) = freshly_computed_lost {
            let lost_json: Vec<Value> = computed
                .iter()
                .map(|(k, c)| json!({ "kind": k, "count": c }))
                .collect();
            updated_link.insert("lost".into(), Value::Array(lost_json));
            updated_link.insert("hides".into(), json!(true));
            save_office_link(profile, id, Value::Object(updated_link.clone()))?;
        }
        return Err("invalid_request");
    }

    let expected_stamp = if replace {
        None
    } else {
        updated_link
            .get("stamp")
            .and_then(Value::as_object)
            .and_then(|s| {
                let mtime = s
                    .get("mtime")
                    .and_then(Value::as_f64)
                    .filter(|m| m.is_finite() && *m >= 0.0)?;
                let size = s.get("size").and_then(safe_i64).filter(|&n| n >= 0)?;
                Some(FileStamp { mtime, size })
            })
    };

    if let Some(ref exp) = expected_stamp {
        let cur = project_stamp(&root, &rel_path)?;
        if !same_stamp(exp, cur.as_ref()) {
            return Err("conflict");
        }
    }

    let out_bytes = match format {
        "csv" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == SHEET_ENTRY)
                .ok_or("request_failed")?;
            let sheet_bytes = read_content_bytes(profile, &entry.hash, MAX_DISK_FILE_BYTES)?;
            let sheet_text = String::from_utf8_lossy(&sheet_bytes);
            let book = parse_workbook_validate(&sheet_text)?;
            let existing_file = match project_read_bytes(&root, &rel_path, MAX_DISK_FILE_BYTES) {
                Ok((b, _)) => Some(b),
                Err("not_found") => None,
                Err(e) => return Err(e),
            };
            if let Some(ref disk_bytes) = existing_file {
                let slice = disk_bytes
                    .strip_prefix(&[0xef, 0xbb, 0xbf])
                    .unwrap_or(disk_bytes);
                let has_bom = disk_bytes.len() >= 3
                    && disk_bytes[0] == 0xef
                    && disk_bytes[1] == 0xbb
                    && disk_bytes[2] == 0xbf;
                let existing_str = if has_bom {
                    format!("\u{feff}{}", String::from_utf8_lossy(slice))
                } else {
                    String::from_utf8_lossy(slice).into_owned()
                };
                csv_over(&existing_str, &book)?.into_bytes()
            } else {
                let exported = export_sheet_csv(&book, 0)?;
                let (bom, crlf) = updated_link
                    .get("csv")
                    .and_then(Value::as_object)
                    .map(|c| {
                        (
                            c.get("bom").and_then(Value::as_bool) == Some(true),
                            c.get("crlf").and_then(Value::as_bool) == Some(true),
                        )
                    })
                    .unwrap_or((false, false));
                csv_as(exported.as_bytes(), bom, crlf)
            }
        }
        "xlsx" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == SHEET_ENTRY)
                .ok_or("request_failed")?;
            let sheet_bytes = read_content_bytes(profile, &entry.hash, MAX_DISK_FILE_BYTES)?;
            let sheet_text = String::from_utf8_lossy(&sheet_bytes);
            let book = parse_workbook_validate(&sheet_text)?;
            export_xlsx_bytes(title, &book, MAX_DISK_FILE_BYTES)
                .map_err(|e| e.into_save_back_err())?
        }
        "docx" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == DOCUMENT_ENTRY)
                .ok_or("request_failed")?;
            let doc_bytes = read_content_bytes(profile, &entry.hash, MAX_DISK_FILE_BYTES)?;
            let doc_text = String::from_utf8_lossy(&doc_bytes);
            if has_kettu_diagram_refs(&doc_text) {
                return Err("operation_restricted");
            }
            let mut images = HashMap::new();
            for f in &found.files {
                if is_image_path(&f.path) {
                    let bytes = read_content_bytes(profile, &f.hash, MAX_DISK_FILE_BYTES)?;
                    images.insert(f.path.clone(), bytes);
                }
            }
            export_docx_bytes(title, &doc_text, &images, MAX_DISK_FILE_BYTES)
                .map_err(|e| e.into_save_back_err())?
        }
        "pptx" => {
            let entry = found
                .files
                .iter()
                .find(|f| f.path == SLIDES_ENTRY)
                .ok_or("request_failed")?;
            let slides_bytes = read_content_bytes(profile, &entry.hash, MAX_DISK_FILE_BYTES)?;
            let slides_text = String::from_utf8_lossy(&slides_bytes);
            let mut images = HashMap::new();
            let mut image_paths = HashSet::new();
            for f in &found.files {
                if is_image_path(&f.path) {
                    image_paths.insert(f.path.clone());
                    let bytes = read_content_bytes(profile, &f.hash, MAX_DISK_FILE_BYTES)?;
                    images.insert(f.path.clone(), bytes);
                }
            }
            parse_deck_validate(&slides_text, &image_paths)?;
            let deck: Value = serde_json::from_str(&slides_text).map_err(|_| "invalid_request")?;
            export_pptx_bytes(title, &deck, &images, MAX_DISK_FILE_BYTES)
                .map_err(|e| e.into_save_back_err())?
        }
        _ => return Err("request_failed"),
    };

    let new_stamp =
        project_write_bytes(&root, &rel_path, &out_bytes, true, expected_stamp.as_ref())?;

    if let Some(computed) = freshly_computed_lost {
        let lost_json: Vec<Value> = computed
            .iter()
            .map(|(k, c)| json!({ "kind": k, "count": c }))
            .collect();
        updated_link.insert("lost".into(), Value::Array(lost_json));
        updated_link.insert("hides".into(), json!(true));
    }

    let cur_sync = updated_link
        .get("sync")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let cur_ask = updated_link
        .get("ask")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let next_sync = sync_opt.unwrap_or(cur_sync);
    let next_ask = ask_opt.unwrap_or(cur_ask);
    updated_link.insert("sync".into(), json!(next_sync));
    updated_link.insert("ask".into(), json!(next_ask));
    updated_link.insert("stamp".into(), new_stamp.to_json());
    if next_sync {
        updated_link.remove("stopped");
    }
    save_office_link(profile, id, Value::Object(updated_link))?;
    ctx.project_files = load_project_files(profile)?;
    Ok(rel_path)
}
