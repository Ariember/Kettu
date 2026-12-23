//! Rename, atomic batch move with rollback, atomic batch copy with free-name
//! reservation and rollback, and delete (permanent removal or trash path resolution).

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

use super::platform::{
    EntryKind, check_posix_access, create_symlink, is_dir_symlink, is_gone_io,
    is_symlink_or_reparse, lstat_path, make_dir_writable, preserve_file_mode_fd, rename_new,
    set_dir_mode, stat_path,
};
use super::{
    FileIoError, FileIoResult, NativeCopyResult, NativeMoveLockPlan, NativeMoveResult,
    NativeRenamePlan, PlatformKind, canonicalize_strip, editable_relative, folder_of, lock_key,
    make_folders_with_tracking, name_of, normalize_folder, real_entry, real_folder, real_root,
    remove_empty_folders, within_paths,
};
use crate::host_paths::{dirname_for_platform, join_path, path_key};

/// Copies named after a taken name: `name copy.ext`, then `name copy 2.ext` and on.
const COPY_NAMES: usize = 1_000;
const MAX_COPY_DEPTH: usize = 256;
const MAX_FILE_NAME_LENGTH: usize = 255;

fn file_name_length(value: &str, utf16: bool) -> usize {
    if utf16 {
        value.encode_utf16().count()
    } else {
        value.len()
    }
}

fn truncate_file_stem(stem: &str, max_units: usize, utf16: bool) -> &str {
    if max_units == 0 {
        return "";
    }
    let mut used = 0usize;
    let mut end = 0usize;
    for ch in stem.chars() {
        let cost = if utf16 { ch.len_utf16() } else { ch.len_utf8() };
        if used + cost > max_units {
            break;
        }
        used += cost;
        end += ch.len_utf8();
    }
    &stem[..end]
}

pub(super) fn copy_name(
    name: &str,
    n: usize,
    folder: bool,
    platform: PlatformKind,
) -> Option<String> {
    let dot = if folder { None } else { name.rfind('.') };
    // A leading dot starts a name such as `.env`, not an extension.
    let (stem, extension) = match dot {
        Some(idx) if idx > 0 => (&name[..idx], &name[idx..]),
        _ => (name, ""),
    };
    let suffix = if n > 1 {
        format!(" copy {n}")
    } else {
        " copy".to_string()
    };
    let utf16 = platform.is_windows();
    let candidate = format!("{stem}{suffix}{extension}");
    if file_name_length(&candidate, utf16) <= MAX_FILE_NAME_LENGTH {
        return Some(candidate);
    }
    let fixed = file_name_length(&suffix, utf16) + file_name_length(extension, utf16);
    let stem_budget = MAX_FILE_NAME_LENGTH.saturating_sub(fixed);
    let truncated_stem = truncate_file_stem(stem, stem_budget, utf16);
    if truncated_stem.is_empty() {
        return None;
    }
    Some(format!("{truncated_stem}{suffix}{extension}"))
}

pub(super) fn is_directory_rename_into_itself(
    source: &str,
    target: &str,
    platform: PlatformKind,
) -> bool {
    let parent = folder_of(target);
    if parent.is_empty() {
        return false;
    }
    if platform.is_windows() {
        let parent_lower = parent.to_lowercase();
        let source_lower = source.to_lowercase();
        parent_lower == source_lower || parent_lower.starts_with(&format!("{source_lower}/"))
    } else {
        parent == source || parent.starts_with(&format!("{source}/"))
    }
}

fn precheck_parent_folders(
    top: &str,
    relative: &str,
    forbidden_dir: Option<&str>,
    forbidden_file_id: Option<(u64, u64)>,
    forbidden_source: &str,
    platform: PlatformKind,
) -> FileIoResult<()> {
    if relative.is_empty() {
        return Ok(());
    }
    let is_windows = platform.is_windows();
    let mut current = top.to_string();
    for segment in relative.split('/') {
        let next = join_path(&current, segment, is_windows);
        let resolved = match canonicalize_strip(&next, platform) {
            Ok(path) => path,
            Err(err) if is_gone_io(&err) => return Ok(()),
            Err(err) => return Err(FileIoError::from_os("realpath", &err)),
        };
        if !within_paths(top, &resolved, platform) {
            return Err(FileIoError::domain("outside_project", relative));
        }
        let info =
            stat_path(Path::new(&resolved)).map_err(|err| FileIoError::from_os("stat", &err))?;
        if info.kind != EntryKind::Directory {
            return Err(FileIoError::domain("not_folder", relative));
        }
        let same_inode = forbidden_file_id.is_some_and(|id| id.1 != 0 && info.file_id == Some(id));
        if let Some(forbidden) = forbidden_dir
            && (within_paths(forbidden, &resolved, platform) || same_inode)
        {
            return Err(FileIoError::domain("move_into_itself", forbidden_source));
        }
        current = resolved;
    }
    Ok(())
}

pub(super) fn prepare_rename_sync(
    root: &str,
    from: &str,
    to: &str,
    platform: PlatformKind,
) -> FileIoResult<Option<NativeRenamePlan>> {
    let source = editable_relative(from, platform)?;
    let target = editable_relative(to, platform)?;
    if source == target {
        return Ok(None);
    }
    let top = real_root(root, platform)?;
    let real = real_entry(root, &source, platform)?;
    let info =
        lstat_path(Path::new(&real)).map_err(|err| FileIoError::from_fs("lstat", &err, &source))?;

    let mut real_dir: Option<String> = None;
    let mut real_dir_id: Option<(u64, u64)> = None;
    if info.kind == EntryKind::Directory {
        if is_directory_rename_into_itself(&source, &target, platform) {
            return Err(FileIoError::domain("move_into_itself", &source));
        }
        let canonical = canonicalize_strip(&real, platform)
            .map_err(|err| FileIoError::from_fs("realpath", &err, &source))?;
        if !within_paths(&top, &canonical, platform) {
            return Err(FileIoError::domain("outside_project", &source));
        }
        real_dir = Some(canonical);
        real_dir_id = info.file_id;
    }

    let target_folder = folder_of(&target);
    precheck_parent_folders(
        &top,
        target_folder,
        real_dir.as_deref(),
        real_dir_id,
        &source,
        platform,
    )?;
    let (parent, created) = make_folders_with_tracking(root, target_folder, platform)?;
    if let Some(ref dir) = real_dir
        && within_paths(dir, &parent, platform)
    {
        remove_empty_folders(&created);
        return Err(FileIoError::domain("move_into_itself", &source));
    }
    let destination = join_path(&parent, name_of(&target), platform.is_windows());
    let real_lock_key = lock_key(&real, platform);
    let dest_lock_key = lock_key(&destination, platform);
    Ok(Some(NativeRenamePlan {
        source,
        target,
        file_id: info.file_id.map(|(dev, ino)| format!("{dev}:{ino}")),
        real_lock_key,
        dest_lock_key,
        created_parents: (!created.is_empty()).then_some(created),
    }))
}

pub(super) fn commit_rename_sync(
    root: &str,
    plan: &NativeRenamePlan,
    platform: PlatformKind,
) -> FileIoResult<()> {
    let res = (|| -> FileIoResult<()> {
        let source = editable_relative(&plan.source, platform)?;
        let target = editable_relative(&plan.target, platform)?;
        // Either parent may have been changed to a link while the host waited for its locks.
        let real = real_entry(root, &source, platform)?;
        let destination = real_entry(root, &target, platform)?;
        if lock_key(&real, platform) != plan.real_lock_key
            || lock_key(&destination, platform) != plan.dest_lock_key
        {
            return Err(FileIoError::domain("changed_since_read", &source));
        }
        let current_info = lstat_path(Path::new(&real))
            .map_err(|err| FileIoError::from_fs("lstat", &err, &source))?;
        if plan.file_id.is_some()
            && current_info
                .file_id
                .map(|(dev, ino)| format!("{dev}:{ino}"))
                != plan.file_id
        {
            return Err(FileIoError::domain("changed_since_read", &source));
        }
        let there = match lstat_path(Path::new(&destination)) {
            Ok(meta) => Some(meta),
            Err(err) if is_gone_io(&err) => None,
            Err(err) => return Err(FileIoError::from_os("lstat", &err)),
        };
        // Only a change of case finds the entry itself there; another name of a hard link does not.
        let itself = there.is_some_and(|meta| {
            meta.file_id.is_some()
                && meta.file_id == current_info.file_id
                && Path::new(&real).parent() == Path::new(&destination).parent()
                && name_of(&source).to_lowercase() == name_of(&target).to_lowercase()
        });
        if there.is_some() && !itself {
            return Err(FileIoError::domain("already_exists", target));
        }
        if itself {
            fs::rename(&real, &destination)
        } else {
            rename_new(Path::new(&real), Path::new(&destination))
        }
        .map_err(|err| rename_error(&err, &target))
    })();
    if res.is_err()
        && let Some(ref created) = plan.created_parents
    {
        remove_empty_folders(created);
    }
    res
}

fn rename_error(err: &io::Error, target: &str) -> FileIoError {
    if err.kind() == io::ErrorKind::AlreadyExists {
        FileIoError::domain("already_exists", target)
    } else {
        FileIoError::from_os("rename", err)
    }
}

pub(super) fn plan_move_locks_sync(
    root: &str,
    relative_paths: &[String],
    folder: &str,
    platform: PlatformKind,
) -> FileIoResult<NativeMoveLockPlan> {
    let into = normalize_folder(folder, platform)?;
    if into.split('/').any(|seg| seg == ".git") {
        return Err(FileIoError::domain("inside_git", &into));
    }
    let initial_parent = real_folder(root, &into, platform)?;
    let parent_lock_key = lock_key(&initial_parent, platform);
    let mut lock_keys = Vec::with_capacity(1 + relative_paths.len() * 2);
    lock_keys.push(parent_lock_key.clone());
    let is_windows = platform.is_windows();
    for relative_path in relative_paths {
        let source = editable_relative(relative_path, platform)?;
        let real = real_entry(root, &source, platform)?;
        let dest = join_path(&initial_parent, name_of(&source), is_windows);
        lock_keys.push(lock_key(&real, platform));
        lock_keys.push(lock_key(&dest, platform));
    }
    Ok(NativeMoveLockPlan {
        parent_lock_key,
        lock_keys,
    })
}

struct ValidatedMoveItem {
    source: String,
    real: String,
    source_parent: String,
    destination: String,
    target: String,
    is_directory: bool,
    real_dir: Option<String>,
    no_op: bool,
}

pub(super) fn execute_move_sync(
    root: &str,
    relative_paths: &[String],
    folder: &str,
    platform: PlatformKind,
    expected_parent_lock_key: &str,
    lock_keys: &[String],
) -> FileIoResult<NativeMoveResult> {
    let into = normalize_folder(folder, platform)?;
    if into.split('/').any(|seg| seg == ".git") {
        return Err(FileIoError::domain("inside_git", &into));
    }
    let top = real_root(root, platform)?;
    let parent = real_folder(root, &into, platform)?;
    if lock_key(&parent, platform) != expected_parent_lock_key {
        return Ok(NativeMoveResult {
            status: "relock".to_string(),
            moved: Vec::new(),
        });
    }

    let is_windows = platform.is_windows();
    let parent_key = path_key(&parent, is_windows);
    let lock_key_set: HashSet<&str> = lock_keys.iter().map(String::as_str).collect();

    // Pass 1: validate every source (syntax, confinement, existence, self/descendant containment).
    let mut validated = Vec::with_capacity(relative_paths.len());
    for relative_path in relative_paths {
        let source = editable_relative(relative_path, platform)?;
        let real = real_entry(root, &source, platform)?;
        let info = lstat_path(Path::new(&real))
            .map_err(|err| FileIoError::from_fs("lstat", &err, &source))?;
        let is_directory = info.kind == EntryKind::Directory;
        let name = name_of(&source);
        let target = if into.is_empty() {
            name.to_string()
        } else {
            format!("{into}/{name}")
        };
        let destination = join_path(&parent, name, is_windows);
        if !lock_key_set.contains(lock_key(&real, platform).as_str())
            || !lock_key_set.contains(lock_key(&destination, platform).as_str())
        {
            return Ok(NativeMoveResult {
                status: "relock".to_string(),
                moved: Vec::new(),
            });
        }
        let mut real_dir = None;
        if is_directory {
            let canonical = canonicalize_strip(&real, platform)
                .map_err(|err| FileIoError::from_fs("realpath", &err, &source))?;
            if !within_paths(&top, &canonical, platform) {
                return Err(FileIoError::domain("outside_project", &source));
            }
            if is_directory_rename_into_itself(&source, &target, platform)
                || within_paths(&canonical, &parent, platform)
            {
                return Err(FileIoError::domain("move_into_itself", &source));
            }
            real_dir = Some(canonical);
        }
        let source_parent = dirname_for_platform(&real, is_windows);
        let no_op = path_key(&source_parent, is_windows) == parent_key;
        validated.push(ValidatedMoveItem {
            source,
            real,
            source_parent,
            destination,
            target,
            is_directory,
            real_dir,
            no_op,
        });
    }

    // Pass 2: check overlapping sources, destination conflicts, and POSIX permissions.
    let mut seen_sources = HashSet::new();
    let mut seen_destinations = HashSet::new();
    let moved_dirs: HashSet<String> = validated
        .iter()
        .filter(|item| !item.no_op)
        .filter_map(|item| item.real_dir.as_deref())
        .map(|dir| lock_key(dir, platform))
        .collect();
    let mut plan: Vec<ValidatedMoveItem> = Vec::new();

    for item in validated {
        if item.no_op {
            continue;
        }
        let source_key = lock_key(&item.real, platform);
        if !seen_sources.insert(source_key) {
            continue;
        }
        if Path::new(&item.real)
            .ancestors()
            .skip(1)
            .any(|dir| moved_dirs.contains(&lock_key(&dir.to_string_lossy(), platform)))
        {
            return Err(FileIoError::domain("move_into_itself", &item.source));
        }
        let destination_key = lock_key(&item.destination, platform);
        if !seen_destinations.insert(destination_key) {
            return Err(FileIoError::domain("already_exists", &item.target));
        }
        let there = match lstat_path(Path::new(&item.destination)) {
            Ok(meta) => Some(meta),
            Err(err) if is_gone_io(&err) => None,
            Err(err) => return Err(FileIoError::from_fs("lstat", &err, &item.target)),
        };
        if there.is_some() {
            return Err(FileIoError::domain("already_exists", &item.target));
        }
        plan.push(item);
    }

    if plan.is_empty() {
        return Ok(NativeMoveResult {
            status: "done".to_string(),
            moved: Vec::new(),
        });
    }

    if !is_windows {
        let parent_subject = if into.is_empty() { root } else { &into };
        check_posix_access(Path::new(&parent), false, true, true, false)
            .map_err(|err| FileIoError::from_fs("access", &err, parent_subject))?;
        let mut checked_parents = HashSet::new();
        for item in &plan {
            let src_parent_key = lock_key(&item.source_parent, platform);
            if checked_parents.insert(src_parent_key) {
                let folder_subj = folder_of(&item.source);
                let subj = if folder_subj.is_empty() {
                    root
                } else {
                    folder_subj
                };
                check_posix_access(Path::new(&item.source_parent), false, true, true, false)
                    .map_err(|err| FileIoError::from_fs("access", &err, subj))?;
            }
            if item.is_directory {
                check_posix_access(Path::new(&item.real), false, true, true, false)
                    .map_err(|err| FileIoError::from_fs("access", &err, &item.source))?;
            }
        }
    }

    // Pass 3: execute renames and roll back in reverse order on unexpected I/O failure.
    let mut moved: Vec<(&str, &str, String)> = Vec::with_capacity(plan.len());
    for item in &plan {
        match rename_new(Path::new(&item.real), Path::new(&item.destination)) {
            Ok(()) => moved.push((&item.real, &item.destination, item.target.clone())),
            Err(err) => {
                let mut failure = rename_error(&err, &item.target);
                for (from, to, _) in moved.iter().rev() {
                    if let Err(rollback) = rename_new(Path::new(to), Path::new(from)) {
                        failure = FileIoError::from_os("rename rollback", &rollback);
                    }
                }
                return Err(failure);
            }
        }
    }

    Ok(NativeMoveResult {
        status: "done".to_string(),
        moved: moved.into_iter().map(|(_, _, target)| target).collect(),
    })
}

fn free_name(
    folder: &str,
    name: &str,
    is_folder: bool,
    platform: PlatformKind,
    reserved: &mut HashSet<String>,
) -> FileIoResult<String> {
    let is_windows = platform.is_windows();
    for n in 0..=COPY_NAMES {
        let candidate = if n == 0 {
            name.to_string()
        } else {
            copy_name(name, n, is_folder, platform)
                .ok_or_else(|| FileIoError::domain("copy_name_too_long", name))?
        };
        let full = join_path(folder, &candidate, is_windows);
        let key = lock_key(&full, platform);
        if reserved.contains(&key) {
            continue;
        }
        match lstat_path(Path::new(&full)) {
            Ok(_) => continue,
            Err(err) if is_gone_io(&err) => {
                reserved.insert(key);
                return Ok(candidate);
            }
            Err(err) => return Err(FileIoError::from_os("lstat", &err)),
        }
    }
    Err(FileIoError::domain("too_many_copies", name))
}

fn make_writable_tree(target: &Path, is_windows: bool) {
    if is_windows {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(target) else {
        return;
    };
    if is_symlink_or_reparse(&meta) || !meta.is_dir() {
        return;
    }
    make_dir_writable(target, false);
    let Ok(entries) = fs::read_dir(target) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            make_writable_tree(&path, false);
        }
    }
}

fn remove_path_no_follow(target: &Path) -> io::Result<()> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    if is_symlink_or_reparse(&meta) {
        if is_dir_symlink(&meta) {
            fs::remove_dir(target)
        } else {
            fs::remove_file(target)
        }
    } else if meta.is_dir() {
        fs::remove_dir_all(target)
    } else {
        fs::remove_file(target)
    }
}

fn remove_created(target: &Path, is_windows: bool) {
    if remove_path_no_follow(target).is_ok() {
        return;
    }
    if is_windows {
        return;
    }
    make_writable_tree(target, false);
    let _ = remove_path_no_follow(target);
}

fn copy_entry_no_overwrite(
    src: &Path,
    dest: &Path,
    platform: PlatformKind,
    depth: usize,
) -> FileIoResult<()> {
    if depth > MAX_COPY_DEPTH {
        return Err(FileIoError::from_os(
            "copy",
            &io::Error::new(io::ErrorKind::InvalidInput, "directory nesting too deep"),
        ));
    }
    let is_windows = platform.is_windows();
    let src_meta = fs::symlink_metadata(src).map_err(|err| FileIoError::from_os("lstat", &err))?;

    if is_symlink_or_reparse(&src_meta) {
        let target = fs::read_link(src).map_err(|err| FileIoError::from_os("readlink", &err))?;
        return create_symlink(&target, dest, &src_meta)
            .map_err(|err| FileIoError::from_os("symlink", &err));
    }

    if src_meta.is_file() {
        let mut src_file = File::open(src).map_err(|err| FileIoError::from_os("open", &err))?;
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

        let mut dst_file = options
            .open(dest)
            .map_err(|err| FileIoError::from_os("open", &err))?;
        let copy_res = io::copy(&mut src_file, &mut dst_file)
            .map_err(|err| FileIoError::from_os("copy", &err))
            .and_then(|_| {
                preserve_file_mode_fd(&dst_file, src_mode, is_windows)
                    .map_err(|err| FileIoError::from_os("fchmod", &err))
            });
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

        fs::create_dir(dest).map_err(|err| FileIoError::from_os("mkdir", &err))?;
        let entries = fs::read_dir(src).map_err(|err| FileIoError::from_os("readdir", &err))?;
        for entry_res in entries {
            let entry = entry_res.map_err(|err| FileIoError::from_os("readdir", &err))?;
            let child_src = entry.path();
            let child_dest = dest.join(entry.file_name());
            copy_entry_no_overwrite(&child_src, &child_dest, platform, depth + 1)?;
        }
        set_dir_mode(dest, src_mode, is_windows)
            .map_err(|err| FileIoError::from_os("chmod", &err))?;
        return Ok(());
    }

    Err(FileIoError::from_os(
        "copy",
        &io::Error::new(io::ErrorKind::InvalidInput, "unsupported file type"),
    ))
}

pub(super) fn execute_copy_sync(
    root: &str,
    relative_paths: &[String],
    folder: &str,
    platform: PlatformKind,
    expected_parent_lock_key: &str,
) -> FileIoResult<NativeCopyResult> {
    let into = normalize_folder(folder, platform)?;
    if into.split('/').any(|seg| seg == ".git") {
        return Err(FileIoError::domain("inside_git", &into));
    }
    let top = real_root(root, platform)?;
    let parent = real_folder(root, &into, platform)?;
    if lock_key(&parent, platform) != expected_parent_lock_key {
        return Ok(NativeCopyResult {
            status: "relock".to_string(),
            copied: Vec::new(),
        });
    }

    let is_windows = platform.is_windows();

    // Pass 1: validate every source before allocating names or mutating the filesystem.
    let mut sources: Vec<(String, String, bool)> = Vec::with_capacity(relative_paths.len());
    for relative_path in relative_paths {
        let source = editable_relative(relative_path, platform)?;
        let real = real_entry(root, &source, platform)?;
        let info = lstat_path(Path::new(&real))
            .map_err(|err| FileIoError::from_fs("lstat", &err, &source))?;
        let is_directory = info.kind == EntryKind::Directory;
        let is_link = info.kind == EntryKind::Symlink;
        if !is_directory && !is_link && info.kind != EntryKind::File {
            return Err(FileIoError::domain("not_file_or_folder", &source));
        }
        if is_directory {
            let real_dir = canonicalize_strip(&real, platform)
                .map_err(|err| FileIoError::from_fs("realpath", &err, &source))?;
            if !within_paths(&top, &real_dir, platform) {
                return Err(FileIoError::domain("outside_project", &source));
            }
            if within_paths(&real_dir, &parent, platform) {
                return Err(FileIoError::domain("copy_into_itself", &source));
            }
        }
        if is_link {
            fs::read_link(Path::new(&real))
                .map_err(|err| FileIoError::from_fs("readlink", &err, &source))?;
        } else if !is_windows {
            check_posix_access(Path::new(&real), true, false, is_directory, false)
                .map_err(|err| FileIoError::from_fs("access", &err, &source))?;
        }
        sources.push((source, real, is_directory));
    }

    if sources.is_empty() {
        return Ok(NativeCopyResult {
            status: "done".to_string(),
            copied: Vec::new(),
        });
    }

    if !is_windows {
        let parent_subject = if into.is_empty() { root } else { &into };
        check_posix_access(Path::new(&parent), false, true, true, false)
            .map_err(|err| FileIoError::from_fs("access", &err, parent_subject))?;
    }

    // Pass 2: reserve free destination names for the entire batch before writing anything.
    let mut reserved = HashSet::new();
    let mut plan: Vec<(String, String)> = Vec::with_capacity(sources.len());
    for (source, real, is_directory) in sources {
        let name = free_name(
            &parent,
            name_of(&source),
            is_directory,
            platform,
            &mut reserved,
        )?;
        plan.push((real, name));
    }

    // Pass 3: execute copies and roll back newly created targets on unexpected I/O failure.
    let mut copied = Vec::with_capacity(plan.len());
    let mut created: Vec<String> = Vec::with_capacity(plan.len());
    for (real, name) in plan {
        let dest = join_path(&parent, &name, is_windows);
        if let Err(err) = copy_entry_no_overwrite(Path::new(&real), Path::new(&dest), platform, 0) {
            if err.os_code() != Some("EEXIST") {
                remove_created(Path::new(&dest), is_windows);
            }
            for prev in created.iter().rev() {
                remove_created(Path::new(prev), is_windows);
            }
            return Err(err);
        }
        created.push(dest);
        copied.push(if into.is_empty() {
            name
        } else {
            format!("{into}/{name}")
        });
    }

    Ok(NativeCopyResult {
        status: "done".to_string(),
        copied,
    })
}

pub(super) fn delete_entries_sync(
    root: &str,
    relative_paths: &[String],
    permanently: bool,
    platform: PlatformKind,
) -> FileIoResult<Vec<String>> {
    let mut entries = Vec::with_capacity(relative_paths.len());
    for relative_path in relative_paths {
        let relative = editable_relative(relative_path, platform)?;
        let real = match real_entry(root, &relative, platform) {
            Ok(real) => real,
            Err(err) if err.is_not_found() => continue,
            Err(err) => return Err(err),
        };
        match lstat_path(Path::new(&real)) {
            Ok(_) => entries.push(real),
            Err(err) if is_gone_io(&err) => continue,
            Err(err) => return Err(FileIoError::from_os("lstat", &err)),
        }
    }
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    if !permanently {
        return Ok(entries);
    }
    for real in entries {
        remove_path_no_follow(Path::new(&real)).map_err(|err| FileIoError::from_os("rm", &err))?;
    }
    Ok(Vec::new())
}
