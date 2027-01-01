//! Mutating file/folder tree operations: `rename`, `move`, `copy`, `delete`, and `prepareDelete`.
//!
//! Mirrors `native/desktop/preview/live-files.ts` and `native/host-kernel/src/file_io/mutate.rs`:
//! symlinks are moved/copied/removed as links themselves, batch operations pre-validate all
//! sources and destinations and roll back on I/O failure, and stateless callers without local
//! trash/nonce context are rejected with `"operation_restricted"` before any filesystem side effects.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::platform::{
    EntryKind, check_posix_access, create_symlink, is_taken_io, lstat_entry, make_dir_writable,
    preserve_file_mode_fd, remove_path_no_follow, rename_new, set_dir_mode, stat_entry,
};
use super::roots::resolve_target_root;
use super::write::{
    copy_file_name, folder_of, make_folders_with_tracking, name_of, optional_folder, real_folder,
    remove_empty_folders,
};
use super::{
    CanonicalRoot, check_optional_fields, is_git_or_short_alias, is_gone_error, is_safe_path,
    is_symlink_or_reparse, path_key, relative_from_canonical, require_safe_path, validate_root,
    within_key,
};

use super::trash;

const MAX_COPY_PATHS: usize = 50;
const MAX_DELETE_PATHS: usize = 256;
const COPY_NAMES_LIMIT: usize = 1_000;
const MAX_COPY_DEPTH: usize = 256;

fn lock_key(path: &Path) -> String {
    let key = path_key(path);
    if cfg!(target_os = "macos") {
        key.to_lowercase()
    } else {
        key
    }
}

fn batch_segment_key(segment: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) {
        segment.to_lowercase()
    } else {
        segment.to_owned()
    }
}

fn is_relative_path_within(path: &str, folder: &str) -> bool {
    let path_segs: Vec<&str> = path
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    let folder_segs: Vec<&str> = folder
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if folder_segs.is_empty() || path_segs.len() < folder_segs.len() {
        return false;
    }
    folder_segs
        .iter()
        .zip(path_segs.iter())
        .all(|(f, p)| batch_segment_key(f) == batch_segment_key(p))
}

fn outermost_paths(paths: Vec<String>) -> Vec<String> {
    let mut unique = Vec::with_capacity(paths.len());
    for item in paths {
        if !unique.contains(&item) {
            unique.push(item);
        }
    }
    let snapshot = unique.clone();
    unique.retain(|item| {
        !snapshot.iter().any(|other| {
            other != item
                && item.len() > other.len()
                && item.starts_with(other.as_str())
                && item.as_bytes()[other.len()] == b'/'
        })
    });
    unique
}

fn parse_safe_path_array(raw: Option<&Value>, max_len: usize) -> Result<Vec<String>, &'static str> {
    let arr = raw.and_then(Value::as_array).ok_or("invalid_request")?;
    if arr.is_empty() || arr.len() > max_len {
        return Err("invalid_request");
    }
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let path = item.as_str().ok_or("invalid_path")?;
        if !is_safe_path(path) {
            return Err("invalid_path");
        }
        out.push(path.to_owned());
    }
    Ok(outermost_paths(out))
}

fn find_self_contained_batch_target<'a>(paths: &'a [String], folder: &str) -> Option<&'a str> {
    if folder.is_empty() {
        return None;
    }
    paths
        .iter()
        .find(|src| !src.is_empty() && is_relative_path_within(folder, src))
        .map(String::as_str)
}

fn has_duplicate_batch_move_target(paths: &[String]) -> bool {
    let mut seen_sources = HashSet::new();
    let mut seen_targets = HashSet::new();
    for src in paths {
        if src.is_empty() || !seen_sources.insert(src.as_str()) {
            continue;
        }
        let target_key = batch_segment_key(name_of(src));
        if !seen_targets.insert(target_key) {
            return true;
        }
    }
    false
}

/// Resolves the parent folder strictly inside `root` and joins the leaf name WITHOUT following
/// a symlink at the leaf, so rename/move/copy/delete operate on links themselves.
fn real_entry(root: &CanonicalRoot, rel: &str) -> Result<PathBuf, &'static str> {
    let parent = real_folder(root, folder_of(rel))?;
    Ok(parent.join(name_of(rel)))
}

fn is_directory_rename_into_itself(source: &str, target: &str) -> bool {
    let parent = folder_of(target);
    if parent.is_empty() {
        return false;
    }
    if cfg!(windows) {
        let p = parent.to_lowercase();
        let s = source.to_lowercase();
        p == s || p.starts_with(&format!("{s}/"))
    } else {
        parent == source || parent.starts_with(&format!("{source}/"))
    }
}

fn precheck_parent_folders(
    root: &CanonicalRoot,
    rel_folder: &str,
    forbidden_dir_key: Option<&str>,
    forbidden_file_id: Option<(u64, u64)>,
) -> Result<(), &'static str> {
    if rel_folder.is_empty() {
        return Ok(());
    }
    let mut current = root.path.clone();
    for segment in rel_folder.split('/') {
        let next = current.join(segment);
        let resolved = match fs::canonicalize(&next) {
            Ok(p) => p,
            Err(err) if is_gone_error(&err) => return Ok(()),
            Err(_) => return Err("request_failed"),
        };
        let resolved_key = path_key(&resolved);
        if !within_key(&root.key, &resolved_key) {
            return Err("operation_restricted");
        }
        let info = stat_entry(&resolved).map_err(|_| "request_failed")?;
        if info.kind != EntryKind::Directory {
            return Err("invalid_request");
        }
        let same_inode = forbidden_file_id.is_some_and(|id| id.1 != 0 && info.file_id == Some(id));
        if forbidden_dir_key.is_some_and(|dir| within_key(dir, &resolved_key)) || same_inode {
            return Err("invalid_request");
        }
        current = resolved;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Action: rename
// ---------------------------------------------------------------------------

pub(super) fn handle_rename(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["from", "to"], &["root"])?;
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    let from = require_safe_path(body, "from")?;
    let to = require_safe_path(body, "to")?;
    if from == to
        || (to.len() > from.len() && to.starts_with(from) && to.as_bytes()[from.len()] == b'/')
    {
        return Err("invalid_path");
    }

    let canonical_root = validate_root(&target_root)?;
    let real = real_entry(&canonical_root, from)?;
    let info = lstat_entry(&real).map_err(|err| {
        if is_gone_error(&err) {
            "not_found"
        } else {
            "request_failed"
        }
    })?;

    let mut real_dir_key: Option<String> = None;
    let mut real_dir_id: Option<(u64, u64)> = None;
    if info.kind == EntryKind::Directory {
        if is_directory_rename_into_itself(from, to) {
            return Err("invalid_request");
        }
        let canonical = fs::canonicalize(&real).map_err(|err| {
            if is_gone_error(&err) {
                "not_found"
            } else {
                "operation_restricted"
            }
        })?;
        let dir_key = path_key(&canonical);
        if !within_key(&canonical_root.key, &dir_key) {
            return Err("operation_restricted");
        }
        real_dir_key = Some(dir_key);
        real_dir_id = info.file_id;
    }

    let target_folder = folder_of(to);
    precheck_parent_folders(
        &canonical_root,
        target_folder,
        real_dir_key.as_deref(),
        real_dir_id,
    )?;

    let (parent, created) = make_folders_with_tracking(&canonical_root, target_folder)?;
    let parent_key = path_key(&parent);
    if let Some(ref dir_key) = real_dir_key
        && within_key(dir_key, &parent_key)
    {
        remove_empty_folders(&created);
        return Err("invalid_request");
    }

    let destination = parent.join(name_of(to));
    let there = match lstat_entry(&destination) {
        Ok(meta) => Some(meta),
        Err(err) if is_gone_error(&err) => None,
        Err(_) => {
            remove_empty_folders(&created);
            return Err("request_failed");
        }
    };

    // Only a case-only rename in the same directory shares the entry's own file_id.
    let itself = there.is_some_and(|meta| {
        meta.file_id.is_some()
            && meta.file_id == info.file_id
            && real.parent() == destination.parent()
            && name_of(from).to_lowercase() == name_of(to).to_lowercase()
    });
    if there.is_some() && !itself {
        remove_empty_folders(&created);
        return Err("conflict");
    }

    let rename_res = if itself {
        fs::rename(&real, &destination)
    } else {
        rename_new(&real, &destination)
    };
    if let Err(err) = rename_res {
        remove_empty_folders(&created);
        return Err(if is_taken_io(&err) {
            "conflict"
        } else {
            "request_failed"
        });
    }
    Ok(Value::Null)
}

// ---------------------------------------------------------------------------
// Action: move (all-or-nothing 3-pass batch move with rollback)
// ---------------------------------------------------------------------------

struct ValidatedMoveItem {
    real: PathBuf,
    source_parent: PathBuf,
    destination: PathBuf,
    target: String,
    is_directory: bool,
    real_dir_key: Option<String>,
    no_op: bool,
}

pub(super) fn handle_move(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["paths", "folder"], &["root"])?;
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    let folder = optional_folder(body.get("folder"))?;
    let paths = parse_safe_path_array(body.get("paths"), MAX_COPY_PATHS)?;

    if find_self_contained_batch_target(&paths, folder).is_some() {
        return Err("invalid_path");
    }
    if has_duplicate_batch_move_target(&paths) {
        return Err("conflict");
    }

    let canonical_root = validate_root(&target_root)?;
    let parent = real_folder(&canonical_root, folder)?;
    let parent_key = path_key(&parent);

    // Pass 1: validate every source before touching disk.
    let mut validated = Vec::with_capacity(paths.len());
    for source in &paths {
        let real = real_entry(&canonical_root, source)?;
        let info = lstat_entry(&real).map_err(|err| {
            if is_gone_error(&err) {
                "not_found"
            } else {
                "request_failed"
            }
        })?;
        let is_directory = info.kind == EntryKind::Directory;
        let name = name_of(source);
        let target = if folder.is_empty() {
            name.to_owned()
        } else {
            format!("{folder}/{name}")
        };
        if !is_safe_path(&target) {
            return Err("invalid_path");
        }
        let destination = parent.join(name);

        let mut real_dir_key = None;
        if is_directory {
            let canonical = fs::canonicalize(&real).map_err(|err| {
                if is_gone_error(&err) {
                    "not_found"
                } else {
                    "operation_restricted"
                }
            })?;
            let dir_key = path_key(&canonical);
            if !within_key(&canonical_root.key, &dir_key) {
                return Err("operation_restricted");
            }
            if is_directory_rename_into_itself(source, &target) || within_key(&dir_key, &parent_key)
            {
                return Err("invalid_request");
            }
            real_dir_key = Some(dir_key);
        }

        let source_parent = real.parent().ok_or("request_failed")?.to_path_buf();
        let no_op = path_key(&source_parent) == parent_key;
        validated.push(ValidatedMoveItem {
            real,
            source_parent,
            destination,
            target,
            is_directory,
            real_dir_key,
            no_op,
        });
    }

    // Pass 2: check overlapping sources, destination conflicts, and POSIX directory permissions.
    let mut seen_sources = HashSet::new();
    let mut seen_destinations = HashSet::new();
    let moved_dirs: HashSet<String> = validated
        .iter()
        .filter(|item| !item.no_op)
        .filter_map(|item| item.real_dir_key.clone())
        .collect();
    let mut plan: Vec<ValidatedMoveItem> = Vec::new();

    for item in validated {
        if item.no_op {
            continue;
        }
        if !seen_sources.insert(lock_key(&item.real)) {
            continue;
        }
        if item
            .real
            .ancestors()
            .skip(1)
            .any(|dir| moved_dirs.contains(&path_key(dir)))
        {
            return Err("invalid_request");
        }
        if !seen_destinations.insert(lock_key(&item.destination)) {
            return Err("conflict");
        }
        match lstat_entry(&item.destination) {
            Ok(_) => return Err("conflict"),
            Err(err) if is_gone_error(&err) => {}
            Err(_) => return Err("request_failed"),
        }
        plan.push(item);
    }

    if plan.is_empty() {
        return Ok(json!({ "paths": [] }));
    }

    if !cfg!(windows) {
        check_posix_access(&parent, false, true, true).map_err(|_| "request_failed")?;
        let mut checked_parents = HashSet::new();
        for item in &plan {
            if checked_parents.insert(lock_key(&item.source_parent)) {
                check_posix_access(&item.source_parent, false, true, true)
                    .map_err(|_| "request_failed")?;
            }
            if item.is_directory {
                check_posix_access(&item.real, false, true, true).map_err(|_| "request_failed")?;
            }
        }
    }

    // Pass 3: execute exclusive renames; roll back in reverse order on failure.
    let mut moved: Vec<(&Path, &Path, String)> = Vec::with_capacity(plan.len());
    for item in &plan {
        match rename_new(&item.real, &item.destination) {
            Ok(()) => moved.push((&item.real, &item.destination, item.target.clone())),
            Err(err) => {
                let code = if is_taken_io(&err) {
                    "conflict"
                } else {
                    "request_failed"
                };
                for (from, to, _) in moved.iter().rev() {
                    let _ = rename_new(to, from);
                }
                return Err(code);
            }
        }
    }

    let moved_paths: Vec<String> = moved.into_iter().map(|(_, _, target)| target).collect();
    Ok(json!({ "paths": moved_paths }))
}

// ---------------------------------------------------------------------------
// Action: copy (3-pass free-name reservation + recursive copy + rollback)
// ---------------------------------------------------------------------------

fn free_copy_name(
    parent: &Path,
    folder: &str,
    name: &str,
    is_folder: bool,
    reserved: &mut HashSet<String>,
) -> Result<String, &'static str> {
    for n in 0..=COPY_NAMES_LIMIT {
        let candidate = if n == 0 {
            name.to_owned()
        } else {
            copy_file_name(name, n, is_folder, cfg!(windows)).ok_or("invalid_request")?
        };
        let rel = if folder.is_empty() {
            candidate.clone()
        } else {
            format!("{folder}/{candidate}")
        };
        if !is_safe_path(&rel) {
            continue;
        }
        let full = parent.join(&candidate);
        let key = lock_key(&full);
        if reserved.contains(&key) {
            continue;
        }
        match lstat_entry(&full) {
            Ok(_) => continue,
            Err(err) if is_gone_error(&err) => {
                reserved.insert(key);
                return Ok(candidate);
            }
            Err(_) => return Err("request_failed"),
        }
    }
    Err("conflict")
}

fn make_writable_tree(target: &Path) {
    if cfg!(windows) {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(target) else {
        return;
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return;
    }
    make_dir_writable(target);
    let Ok(entries) = fs::read_dir(target) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            make_writable_tree(&entry.path());
        }
    }
}

fn remove_created(target: &Path) {
    if remove_path_no_follow(target).is_ok() {
        return;
    }
    if !cfg!(windows) {
        make_writable_tree(target);
        let _ = remove_path_no_follow(target);
    }
}

fn copy_entry_no_overwrite(src: &Path, dest: &Path, depth: usize) -> io::Result<()> {
    if depth > MAX_COPY_DEPTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "directory nesting too deep",
        ));
    }
    let src_meta = fs::symlink_metadata(src)?;
    if is_symlink_or_reparse(&src_meta) {
        let target = fs::read_link(src)?;
        return create_symlink(&target, dest, &src_meta);
    }
    if src_meta.is_file() {
        let mut src_file = File::open(src)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        let src_mode = {
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let mode = src_meta.mode() & 0o7777;
            options.mode(mode | 0o600);
            mode
        };
        #[cfg(not(unix))]
        let src_mode = 0u32;

        let mut dst_file = options.open(dest)?;
        let copy_res = io::copy(&mut src_file, &mut dst_file)
            .and_then(|_| preserve_file_mode_fd(&dst_file, src_mode));
        drop(dst_file);
        if let Err(err) = copy_res {
            let _ = fs::remove_file(dest);
            return Err(err);
        }
        return Ok(());
    }
    if src_meta.is_dir() {
        #[cfg(unix)]
        let src_mode = {
            use std::os::unix::fs::MetadataExt;
            src_meta.mode() & 0o7777
        };
        #[cfg(not(unix))]
        let src_mode = 0u32;

        fs::create_dir(dest)?;
        for entry_res in fs::read_dir(src)? {
            let entry = entry_res?;
            copy_entry_no_overwrite(&entry.path(), &dest.join(entry.file_name()), depth + 1)?;
        }
        set_dir_mode(dest, src_mode)?;
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "unsupported file type",
    ))
}

pub(super) fn handle_copy(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    check_optional_fields(body, &["paths", "folder"], &["root"])?;
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    let folder = optional_folder(body.get("folder"))?;
    let paths = parse_safe_path_array(body.get("paths"), MAX_COPY_PATHS)?;

    if paths.iter().any(|src| {
        folder == src
            || (folder.len() > src.len()
                && folder.starts_with(src.as_str())
                && folder.as_bytes()[src.len()] == b'/')
    }) {
        return Err("invalid_path");
    }

    let canonical_root = validate_root(&target_root)?;
    let parent = real_folder(&canonical_root, folder)?;
    let parent_key = path_key(&parent);

    // Pass 1: validate every source before allocating names or mutating disk.
    let mut sources: Vec<(String, PathBuf, bool)> = Vec::with_capacity(paths.len());
    for source in &paths {
        let real = real_entry(&canonical_root, source)?;
        let info = lstat_entry(&real).map_err(|err| {
            if is_gone_error(&err) {
                "not_found"
            } else {
                "request_failed"
            }
        })?;
        let is_directory = info.kind == EntryKind::Directory;
        let is_link = info.kind == EntryKind::Symlink;
        if !is_directory && !is_link && info.kind != EntryKind::File {
            return Err("invalid_request");
        }
        if is_directory {
            let canonical = fs::canonicalize(&real).map_err(|err| {
                if is_gone_error(&err) {
                    "not_found"
                } else {
                    "operation_restricted"
                }
            })?;
            let dir_key = path_key(&canonical);
            if !within_key(&canonical_root.key, &dir_key) {
                return Err("operation_restricted");
            }
            if within_key(&dir_key, &parent_key) {
                return Err("invalid_request");
            }
        }
        if is_link {
            fs::read_link(&real).map_err(|err| {
                if is_gone_error(&err) {
                    "not_found"
                } else {
                    "request_failed"
                }
            })?;
        } else if !cfg!(windows) {
            check_posix_access(&real, true, false, is_directory).map_err(|_| "request_failed")?;
        }
        sources.push((source.clone(), real, is_directory));
    }

    if !cfg!(windows) {
        check_posix_access(&parent, false, true, true).map_err(|_| "request_failed")?;
    }

    // Pass 2: reserve free destination names for the whole batch.
    let mut reserved = HashSet::new();
    let mut plan: Vec<(PathBuf, String)> = Vec::with_capacity(sources.len());
    for (source, real, is_directory) in sources {
        let name = free_copy_name(
            &parent,
            folder,
            name_of(&source),
            is_directory,
            &mut reserved,
        )?;
        plan.push((real, name));
    }

    // Pass 3: execute copies and roll back newly created targets on unexpected I/O failure.
    let mut copied = Vec::with_capacity(plan.len());
    let mut created: Vec<PathBuf> = Vec::with_capacity(plan.len());
    for (real, name) in plan {
        let dest = parent.join(&name);
        if let Err(err) = copy_entry_no_overwrite(&real, &dest, 0) {
            if !is_taken_io(&err) {
                remove_created(&dest);
            }
            for prev in created.iter().rev() {
                remove_created(prev);
            }
            return Err(if is_taken_io(&err) {
                "conflict"
            } else {
                "request_failed"
            });
        }
        created.push(dest);
        copied.push(if folder.is_empty() {
            name
        } else {
            format!("{folder}/{name}")
        });
    }

    Ok(json!({ "paths": copied }))
}

// ---------------------------------------------------------------------------
// Actions: prepareDelete & delete
// ---------------------------------------------------------------------------

pub(super) fn handle_prepare_delete(body: &Map<String, Value>) -> Result<Value, &'static str> {
    if body.contains_key("permanently") {
        check_optional_fields(body, &["path", "permanently"], &[])?;
        body.get("permanently")
            .and_then(Value::as_bool)
            .ok_or("invalid_request")?;
    } else {
        check_optional_fields(body, &["path"], &[])?;
    }
    let _ = require_safe_path(body, "path")?;
    // Stateless callers cannot own per-row confirmation nonces.
    Err("operation_restricted")
}

/// Validates a single local trash target strictly inside `root`, rejecting every symlink,
/// junction/reparse point, cross-device mount, `.git` alias, or canonical-path mismatch.
/// Returns `Ok(None)` when the target is already absent (with no reparse point on any parent).
fn resolve_local_trash_target(
    root: &CanonicalRoot,
    rel: &str,
) -> Result<Option<String>, &'static str> {
    if !is_safe_path(rel) {
        return Err("invalid_path");
    }
    let segments: Vec<&str> = rel.split('/').collect();
    let mut current = root.path.clone();
    let mut current_meta = fs::symlink_metadata(&current).map_err(|_| "operation_restricted")?;
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty() || *seg == "." || *seg == ".." || is_git_or_short_alias(seg) {
            return Err("operation_restricted");
        }
        if !current_meta.is_dir() || is_symlink_or_reparse(&current_meta) {
            return Err("operation_restricted");
        }
        current.push(seg);
        current_meta = match fs::symlink_metadata(&current) {
            Ok(meta) => meta,
            Err(err) if is_gone_error(&err) => return Ok(None),
            Err(_) => return Err("request_failed"),
        };
        if is_symlink_or_reparse(&current_meta) {
            return Err("operation_restricted");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if current_meta.dev() != root.dev {
                return Err("operation_restricted");
            }
        }
        let is_last = idx + 1 == segments.len();
        if is_last {
            if !current_meta.is_file() && !current_meta.is_dir() {
                return Err("operation_restricted");
            }
        } else if !current_meta.is_dir() {
            return Err("invalid_request");
        }
    }

    let expected_key = path_key(&current);
    if expected_key == root.key || !within_key(&root.key, &expected_key) {
        return Err("operation_restricted");
    }

    let canonical = match fs::canonicalize(&current) {
        Ok(path) => path,
        Err(err) if is_gone_error(&err) => return Ok(None),
        Err(_) => return Err("operation_restricted"),
    };
    let canonical_key = path_key(&canonical);
    if canonical_key != expected_key
        || canonical_key == root.key
        || !within_key(&root.key, &canonical_key)
    {
        return Err("operation_restricted");
    }
    let Some(real_rel) = relative_from_canonical(&root.path, &canonical) else {
        return Err("operation_restricted");
    };
    if !is_safe_path(&real_rel) || real_rel.split('/').any(is_git_or_short_alias) {
        return Err("operation_restricted");
    }
    let local_path =
        trash::canonical_to_local_action_path(&canonical).ok_or("operation_restricted")?;
    if path_key(Path::new(&local_path)) != canonical_key {
        return Err("operation_restricted");
    }
    Ok(Some(local_path))
}

pub(super) fn handle_delete(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    handle_local_delete(profile, base, workspace_root, project_str, body, false)
}

pub(super) fn handle_local_delete(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
    allow_trash: bool,
) -> Result<Value, &'static str> {
    handle_local_delete_with_executor(
        profile,
        base,
        workspace_root,
        project_str,
        body,
        allow_trash,
        &trash::TrashOptions::current(),
        &trash::SystemTrashExecutor::current(),
    )
}

#[allow(clippy::too_many_arguments)]
fn handle_local_delete_with_executor<E: trash::TrashExecutor + ?Sized>(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
    allow_trash: bool,
    trash_options: &trash::TrashOptions,
    executor: &E,
) -> Result<Value, &'static str> {
    if !body.contains_key("paths") {
        // Legacy prepareDelete + nonce delete flow requires stateful confirmation store.
        check_optional_fields(body, &["path", "nonce", "permanently"], &[])?;
        let _ = require_safe_path(body, "path")?;
        body.get("permanently")
            .and_then(Value::as_bool)
            .ok_or("invalid_request")?;
        return Err("operation_restricted");
    }

    check_optional_fields(body, &["paths", "permanently", "confirmed"], &["root"])?;
    if project_str.starts_with("kettu-host:") {
        return Err("operation_restricted");
    }
    let target_root =
        resolve_target_root(profile, base, workspace_root, project_str, body.get("root"))?;
    if body.get("confirmed") != Some(&Value::Bool(true)) {
        return Err("operation_restricted");
    }
    let permanently = body
        .get("permanently")
        .and_then(Value::as_bool)
        .ok_or("invalid_request")?;
    let paths = parse_safe_path_array(body.get("paths"), MAX_DELETE_PATHS)?;

    if permanently {
        let canonical_root = validate_root(&target_root)?;
        let mut entries = Vec::with_capacity(paths.len());
        for rel in &paths {
            let real = match real_entry(&canonical_root, rel) {
                Ok(real) => real,
                Err("not_found") => continue,
                Err(code) => return Err(code),
            };
            match lstat_entry(&real) {
                Ok(_) => entries.push(real),
                Err(err) if is_gone_error(&err) => continue,
                Err(_) => return Err("request_failed"),
            }
        }
        for real in entries {
            remove_path_no_follow(&real).map_err(|_| "request_failed")?;
        }

        return Ok(json!({
            "status": "done",
            "paths": paths,
        }));
    }

    if !allow_trash {
        // Stateless path without local system trash permissions fails closed before any side effects.
        return Err("operation_restricted");
    }

    let root_meta = fs::symlink_metadata(&target_root).map_err(|err| {
        if is_gone_error(&err) {
            "project_unavailable"
        } else {
            "operation_restricted"
        }
    })?;
    if !root_meta.is_dir() || is_symlink_or_reparse(&root_meta) {
        return Err("operation_restricted");
    }

    let canonical_root = validate_root(&target_root)?;
    let root_local = trash::canonical_to_local_action_path(&canonical_root.path)
        .ok_or("operation_restricted")?;
    if path_key(Path::new(&root_local)) != canonical_root.key {
        return Err("operation_restricted");
    }

    // Pre-validate every target before touching the OS trash.
    let mut validated: Vec<(String, String)> = Vec::with_capacity(paths.len());
    for rel in &paths {
        let Some(local_path) = resolve_local_trash_target(&canonical_root, rel)? else {
            continue;
        };
        let key = path_key(Path::new(&local_path));
        validated.push((key, local_path));
    }

    let mut unique: Vec<(String, String)> = Vec::with_capacity(validated.len());
    for (key, local_path) in validated {
        if !unique.iter().any(|(existing, _)| existing == &key) {
            unique.push((key, local_path));
        }
    }
    let key_snapshot: Vec<String> = unique.iter().map(|(k, _)| k.clone()).collect();
    let trash_paths: Vec<String> = unique
        .into_iter()
        .filter(|(key, _)| {
            !key_snapshot
                .iter()
                .any(|other| other != key && within_key(other, key))
        })
        .map(|(_, path)| path)
        .collect();

    if trash_paths.is_empty() {
        return Ok(json!({
            "status": "done",
            "paths": paths,
        }));
    }

    match trash::trash_local_paths_with_executor(&trash_paths, trash_options, executor) {
        Ok(trash::TrashOutcome::Done) => Ok(json!({
            "status": "done",
            "paths": paths,
        })),
        Ok(trash::TrashOutcome::NoTrash) => Ok(json!({
            "status": "no-trash",
            "paths": paths,
        })),
        Err(trash::TrashError::InvalidPath) => Err("invalid_path"),
        Err(trash::TrashError::NotFound) => Err("not_found"),
        Err(
            trash::TrashError::TooLarge | trash::TrashError::TimedOut | trash::TrashError::Failed,
        ) => Err("request_failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicU64, Ordering};

    use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64_STANDARD};

    static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

    struct Sandbox {
        root: PathBuf,
    }

    impl Sandbox {
        fn new(label: &str) -> Self {
            let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "kettu-mutate-test-{}-{}-{seq}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("create sandbox dir");
            Self { root }
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.root.join(rel);
            fs::create_dir_all(&path).expect("create dir");
            path
        }

        fn write(&self, base: &Path, rel: &str, bytes: &[u8]) -> PathBuf {
            let path = base.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("create parent");
            }
            fs::write(&path, bytes).expect("write file");
            path
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    struct FakeTrashExecutor {
        available: bool,
        responses: RefCell<Vec<Result<trash::TrashCommandOutput, trash::TrashExecError>>>,
        seen: RefCell<Vec<trash::TrashCommandRequest>>,
    }

    impl FakeTrashExecutor {
        fn new(
            available: bool,
            responses: Vec<Result<trash::TrashCommandOutput, trash::TrashExecError>>,
        ) -> Self {
            Self {
                available,
                responses: RefCell::new(responses),
                seen: RefCell::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<trash::TrashCommandRequest> {
            self.seen.borrow().clone()
        }
    }

    impl trash::TrashExecutor for FakeTrashExecutor {
        fn file_exists(&self, _path: &str) -> bool {
            self.available
        }

        fn run(
            &self,
            request: trash::TrashCommandRequest,
        ) -> Result<trash::TrashCommandOutput, trash::TrashExecError> {
            self.seen.borrow_mut().push(request);
            let mut queue = self.responses.borrow_mut();
            if queue.is_empty() {
                panic!("unexpected trash executor invocation");
            }
            queue.remove(0)
        }
    }

    fn test_trash_options() -> trash::TrashOptions {
        trash::TrashOptions {
            platform: trash::TrashPlatform::current(),
            system_root: Some(r"C:\Windows".to_owned()),
            windir: None,
            timeout: trash::DEFAULT_TRASH_TIMEOUT,
        }
    }

    fn extract_trashed_paths(calls: &[trash::TrashCommandRequest]) -> Vec<String> {
        match trash::TrashPlatform::current() {
            trash::TrashPlatform::Windows => {
                assert_eq!(calls.len(), 1);
                let raw = calls[0].stdin.as_ref().expect("windows stdin");
                let decoded = BASE64_STANDARD.decode(raw).expect("base64");
                let payload: Value = serde_json::from_slice(&decoded).expect("json");
                payload["paths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect()
            }
            trash::TrashPlatform::MacOs => {
                assert_eq!(calls.len(), 1);
                let raw = calls[0].stdin.as_ref().expect("macos stdin");
                let payload: Value = serde_json::from_slice(raw).expect("json");
                payload["paths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_owned())
                    .collect()
            }
            trash::TrashPlatform::Linux => calls.iter().map(|c| c.args[2].clone()).collect(),
            trash::TrashPlatform::Unsupported => Vec::new(),
        }
    }

    fn delete_body(project: &str, value: Value) -> Map<String, Value> {
        let mut obj = value.as_object().unwrap().clone();
        obj.insert("action".to_owned(), Value::String("delete".to_owned()));
        obj.insert("project".to_owned(), Value::String(project.to_owned()));
        obj
    }

    fn create_dir_link(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (link, target);
            false
        }
    }

    #[test]
    fn stateless_handle_delete_rejects_trash_and_keeps_permanent_delete() {
        let sb = Sandbox::new("stateless");
        let ws = sb.dir("ws");
        sb.write(&ws, "keep.txt", b"hello");
        sb.write(&ws, "bye.txt", b"gone");
        let proj = ws.to_str().unwrap();

        let trash_body = delete_body(
            proj,
            json!({
                "paths": ["keep.txt"],
                "permanently": false,
                "confirmed": true,
            }),
        );
        assert_eq!(
            handle_delete(None, &ws, &ws, proj, &trash_body),
            Err("operation_restricted")
        );
        assert!(ws.join("keep.txt").is_file());

        let perm_body = delete_body(
            proj,
            json!({
                "paths": ["bye.txt", "already-missing.txt"],
                "permanently": true,
                "confirmed": true,
            }),
        );
        assert_eq!(
            handle_delete(None, &ws, &ws, proj, &perm_body),
            Ok(json!({ "status": "done", "paths": ["bye.txt", "already-missing.txt"] }))
        );
        assert!(!ws.join("bye.txt").exists());
        assert!(ws.join("keep.txt").is_file());
    }

    #[test]
    fn local_trash_succeeds_skips_missing_and_deduplicates_outermost() {
        let sb = Sandbox::new("success");
        let ws = sb.dir("ws");
        sb.write(&ws, "dir/nested.txt", b"nested");
        sb.write(&ws, "top.txt", b"top");
        let proj = ws.to_str().unwrap();

        // Mixed existing + nested + missing -> only outermost existing canonical paths sent.
        let exec = FakeTrashExecutor::new(
            true,
            vec![
                Ok(trash::TrashCommandOutput {
                    success: true,
                    stdout: "KETTU_TRASH_OK\n".to_owned(),
                }),
                Ok(trash::TrashCommandOutput {
                    success: true,
                    stdout: String::new(),
                }),
            ],
        );
        let body = delete_body(
            proj,
            json!({
                "paths": ["dir", "dir/nested.txt", "missing.txt", "top.txt"],
                "permanently": false,
                "confirmed": true,
            }),
        );
        let res = handle_local_delete_with_executor(
            None,
            &ws,
            &ws,
            proj,
            &body,
            true,
            &test_trash_options(),
            &exec,
        );
        assert_eq!(
            res,
            Ok(json!({
                "status": "done",
                "paths": ["dir", "missing.txt", "top.txt"],
            }))
        );
        let sent = extract_trashed_paths(&exec.calls());
        let expected_dir =
            trash::canonical_to_local_action_path(&fs::canonicalize(ws.join("dir")).unwrap())
                .unwrap();
        let expected_top =
            trash::canonical_to_local_action_path(&fs::canonicalize(ws.join("top.txt")).unwrap())
                .unwrap();
        assert_eq!(sent, vec![expected_dir, expected_top]);
        // Fake executor does not mutate disk; ensures test never deletes real files via OS trash.
        assert!(ws.join("top.txt").is_file());

        // All targets already missing -> succeeds without invoking executor.
        let empty_exec = FakeTrashExecutor::new(true, vec![]);
        let missing_body = delete_body(
            proj,
            json!({
                "paths": ["nope.txt", "absent/sub.txt"],
                "permanently": false,
                "confirmed": true,
            }),
        );
        let res = handle_local_delete_with_executor(
            None,
            &ws,
            &ws,
            proj,
            &missing_body,
            true,
            &test_trash_options(),
            &empty_exec,
        );
        assert_eq!(
            res,
            Ok(json!({
                "status": "done",
                "paths": ["nope.txt", "absent/sub.txt"],
            }))
        );
        assert!(empty_exec.calls().is_empty());
    }

    #[test]
    fn local_trash_handles_no_trash_and_failures_without_permanent_fallback() {
        let sb = Sandbox::new("no-trash");
        let ws = sb.dir("ws");
        sb.write(&ws, "a.txt", b"important");
        let proj = ws.to_str().unwrap();
        let body = delete_body(
            proj,
            json!({
                "paths": ["a.txt"],
                "permanently": false,
                "confirmed": true,
            }),
        );

        // Missing helper binary -> no-trash, file untouched.
        let unavailable = FakeTrashExecutor::new(false, vec![]);
        assert_eq!(
            handle_local_delete_with_executor(
                None,
                &ws,
                &ws,
                proj,
                &body,
                true,
                &test_trash_options(),
                &unavailable,
            ),
            Ok(json!({ "status": "no-trash", "paths": ["a.txt"] }))
        );
        assert!(unavailable.calls().is_empty());
        assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "important");

        // Timeout -> request_failed, file untouched, never retried.
        let timed_out = FakeTrashExecutor::new(true, vec![Err(trash::TrashExecError::TimedOut)]);
        assert_eq!(
            handle_local_delete_with_executor(
                None,
                &ws,
                &ws,
                proj,
                &body,
                true,
                &test_trash_options(),
                &timed_out,
            ),
            Err("request_failed")
        );
        assert_eq!(timed_out.calls().len(), 1);
        assert_eq!(fs::read_to_string(ws.join("a.txt")).unwrap(), "important");

        // Unexpected empty stdout / failure -> request_failed (or no-trash on Linux exit != 0).
        if trash::TrashPlatform::current() == trash::TrashPlatform::Windows {
            let recycle_off = FakeTrashExecutor::new(
                true,
                vec![Ok(trash::TrashCommandOutput {
                    success: false,
                    stdout: "KETTU_ERR:RECYCLE_DISABLED".to_owned(),
                })],
            );
            assert_eq!(
                handle_local_delete_with_executor(
                    None,
                    &ws,
                    &ws,
                    proj,
                    &body,
                    true,
                    &test_trash_options(),
                    &recycle_off,
                ),
                Ok(json!({ "status": "no-trash", "paths": ["a.txt"] }))
            );

            let gone_race = FakeTrashExecutor::new(
                true,
                vec![Ok(trash::TrashCommandOutput {
                    success: false,
                    stdout: "KETTU_ERR:NOT_FOUND".to_owned(),
                })],
            );
            assert_eq!(
                handle_local_delete_with_executor(
                    None,
                    &ws,
                    &ws,
                    proj,
                    &body,
                    true,
                    &test_trash_options(),
                    &gone_race,
                ),
                Err("not_found")
            );
            assert!(ws.join("a.txt").is_file());
        }
    }

    #[test]
    fn local_trash_rejects_unconfirmed_remote_reparse_escape_and_invalid_before_exec() {
        let sb = Sandbox::new("reject");
        let ws = sb.dir("ws");
        let outside = sb.dir("outside");
        let inside_real = sb.dir("ws/real-dir");
        sb.write(&ws, "ok.txt", b"ok");
        sb.write(&outside, "secret.txt", b"outside");
        sb.write(&inside_real, "inner.txt", b"inner");
        let proj = ws.to_str().unwrap();
        let exec = FakeTrashExecutor::new(true, vec![]);

        // Unconfirmed -> operation_restricted.
        let unconfirmed = delete_body(
            proj,
            json!({ "paths": ["ok.txt"], "permanently": false, "confirmed": false }),
        );
        assert_eq!(
            handle_local_delete_with_executor(
                None,
                &ws,
                &ws,
                proj,
                &unconfirmed,
                true,
                &test_trash_options(),
                &exec,
            ),
            Err("operation_restricted")
        );

        // Remote project and remote root -> operation_restricted.
        let remote_proj = "kettu-host:0123456789abcdef0123456789abcdef:/home/alice/repo";
        let remote_body = delete_body(
            remote_proj,
            json!({ "paths": ["ok.txt"], "permanently": false, "confirmed": true }),
        );
        assert_eq!(
            handle_local_delete_with_executor(
                None,
                &ws,
                &ws,
                remote_proj,
                &remote_body,
                true,
                &test_trash_options(),
                &exec,
            ),
            Err("operation_restricted")
        );

        let remote_root_body = delete_body(
            proj,
            json!({
                "paths": ["ok.txt"],
                "permanently": false,
                "confirmed": true,
                "root": remote_proj,
            }),
        );
        assert_eq!(
            handle_local_delete_with_executor(
                None,
                &ws,
                &ws,
                proj,
                &remote_root_body,
                true,
                &test_trash_options(),
                &exec,
            ),
            Err("operation_restricted")
        );

        // Unauthorized external root -> operation_restricted.
        let ext_root_body = delete_body(
            proj,
            json!({
                "paths": ["secret.txt"],
                "permanently": false,
                "confirmed": true,
                "root": outside.to_str().unwrap(),
            }),
        );
        assert_eq!(
            handle_local_delete_with_executor(
                None,
                &ws,
                &ws,
                proj,
                &ext_root_body,
                true,
                &test_trash_options(),
                &exec,
            ),
            Err("operation_restricted")
        );

        // Unsafe paths -> invalid_path.
        for bad in ["../outside/secret.txt", ".git/config", "git~1/x", "CON"] {
            let bad_body = delete_body(
                proj,
                json!({ "paths": [bad], "permanently": false, "confirmed": true }),
            );
            assert_eq!(
                handle_local_delete_with_executor(
                    None,
                    &ws,
                    &ws,
                    proj,
                    &bad_body,
                    true,
                    &test_trash_options(),
                    &exec,
                ),
                Err("invalid_path"),
                "bad={bad}"
            );
        }

        // Reparse point / symlink escape AND in-workspace symlink are both rejected BEFORE exec.
        let out_link = ws.join("out-link");
        if create_dir_link(&out_link, &outside) {
            for target_list in [
                json!(["out-link"]),
                json!(["out-link/secret.txt"]),
                json!(["out-link/does-not-exist.txt"]),
                json!(["ok.txt", "out-link"]),
            ] {
                let link_body = delete_body(
                    proj,
                    json!({ "paths": target_list, "permanently": false, "confirmed": true }),
                );
                assert_eq!(
                    handle_local_delete_with_executor(
                        None,
                        &ws,
                        &ws,
                        proj,
                        &link_body,
                        true,
                        &test_trash_options(),
                        &exec,
                    ),
                    Err("operation_restricted")
                );
            }
        }

        let in_link = ws.join("in-link");
        if create_dir_link(&in_link, &inside_real) {
            let in_link_body = delete_body(
                proj,
                json!({ "paths": ["in-link"], "permanently": false, "confirmed": true }),
            );
            assert_eq!(
                handle_local_delete_with_executor(
                    None,
                    &ws,
                    &ws,
                    proj,
                    &in_link_body,
                    true,
                    &test_trash_options(),
                    &exec,
                ),
                Err("operation_restricted")
            );
        }

        // Symlink/junction workspace root itself is rejected before exec.
        let root_link = sb.root.join("root-link");
        if create_dir_link(&root_link, &ws) {
            let link_proj = root_link.to_str().unwrap();
            let root_link_body = delete_body(
                link_proj,
                json!({ "paths": ["ok.txt"], "permanently": false, "confirmed": true }),
            );
            assert_eq!(
                handle_local_delete_with_executor(
                    None,
                    &root_link,
                    &root_link,
                    link_proj,
                    &root_link_body,
                    true,
                    &test_trash_options(),
                    &exec,
                ),
                Err("operation_restricted")
            );
        }

        // Executor must NEVER have been invoked for any rejected case.
        assert!(exec.calls().is_empty());
        assert_eq!(
            fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "outside"
        );
    }

    #[test]
    fn local_trash_respects_multi_root_authorization_and_worktree_isolation() {
        let sb = Sandbox::new("multi-root-trash");
        let profile = sb.dir("profile");
        let primary = sb.dir("alpha/app");
        let secondary = sb.dir("beta/lib");
        let worktree = sb.dir("alpha/wt");
        sb.write(&secondary, "item.txt", b"secondary");
        sb.write(
            &profile,
            "state/projects.json",
            serde_json::to_string(&json!({
                "version": 1,
                "projects": [{
                    "path": primary.to_str().unwrap(),
                    "folders": [secondary.to_str().unwrap()],
                }],
            }))
            .unwrap()
            .as_bytes(),
        );

        // Authorized secondary root succeeds on main project.
        let exec = FakeTrashExecutor::new(
            true,
            vec![Ok(trash::TrashCommandOutput {
                success: true,
                stdout: "KETTU_TRASH_OK".to_owned(),
            })],
        );
        let primary_str = primary.to_str().unwrap();
        let body = delete_body(
            primary_str,
            json!({
                "paths": ["item.txt"],
                "permanently": false,
                "confirmed": true,
                "root": secondary.to_str().unwrap(),
            }),
        );
        assert_eq!(
            handle_local_delete_with_executor(
                Some(&profile),
                &primary,
                &primary,
                primary_str,
                &body,
                true,
                &test_trash_options(),
                &exec,
            ),
            Ok(json!({ "status": "done", "paths": ["item.txt"] }))
        );
        let expected_item = trash::canonical_to_local_action_path(
            &fs::canonicalize(secondary.join("item.txt")).unwrap(),
        )
        .unwrap();
        assert_eq!(extract_trashed_paths(&exec.calls()), vec![expected_item]);

        // Worktree session must NOT pivot to secondary root.
        let wt_exec = FakeTrashExecutor::new(true, vec![]);
        let wt_str = worktree.to_str().unwrap();
        let wt_body = delete_body(
            wt_str,
            json!({
                "paths": ["item.txt"],
                "permanently": false,
                "confirmed": true,
                "root": secondary.to_str().unwrap(),
            }),
        );
        assert_eq!(
            handle_local_delete_with_executor(
                Some(&profile),
                &primary,
                &worktree,
                wt_str,
                &wt_body,
                true,
                &test_trash_options(),
                &wt_exec,
            ),
            Err("operation_restricted")
        );
        assert!(wt_exec.calls().is_empty());
    }
}
