//! Filesystem safety, symlink/reparse, nested-repo, and occupancy guards.

use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::path::{Component, Path, PathBuf};
use std::{fs, io};

use super::porcelain::PorcelainState;
use super::{OPERATION_RESTRICTED, REQUEST_FAILED};

const MAX_DIR_DEPTH: usize = 64;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

pub(super) type DirCache = HashMap<PathBuf, Vec<String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TargetOccupancy {
    /// Absent on disk or occupied solely by a selected non-deleted file/ancestor.
    Safe,
    /// Occupied by a directory whose descendants are all covered regular files.
    CoveredDirectory,
    /// Occupied by an unselected file, directory, empty folder, symlink, or nested repo.
    Occupied,
    /// Complex, symlink-selected, or ambiguous case that must be rejected before side effects.
    Restricted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DeletedDiskKind {
    Missing,
    Directory,
    NonDirectory,
    AncestorBlocked,
}

pub(super) struct SelectedNonDeleted<'a> {
    pub(super) exact: HashSet<&'a str>,
    pub(super) list: Vec<&'a str>,
}

impl<'a> SelectedNonDeleted<'a> {
    pub(super) fn from_paths(paths: impl IntoIterator<Item = &'a str>) -> Self {
        let mut exact = HashSet::new();
        let mut list = Vec::new();
        for p in paths {
            if exact.insert(p) {
                list.push(p);
            }
        }
        Self { exact, list }
    }

    pub(super) fn is_covered(
        &self,
        canon_root: &Path,
        candidate_rel: &str,
        dir_cache: &mut DirCache,
    ) -> Result<bool, &'static str> {
        if self.exact.contains(candidate_rel) {
            return Ok(true);
        }
        for &sel in &self.list {
            if same_depth_may_alias(candidate_rel, sel)
                && is_same_directory_entry(canon_root, candidate_rel, sel, dir_cache)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn may_alias_segment(a: &str, b: &str) -> bool {
    a == b
        || if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(b)
        } else {
            (!a.is_ascii() && !b.is_ascii()) || a.to_lowercase() == b.to_lowercase()
        }
}

pub(super) fn paths_conflict(a: &str, b: &str) -> bool {
    let (mut sa, mut sb, mut compared) = (a.split('/'), b.split('/'), false);
    while let (Some(xa), Some(xb)) = (sa.next(), sb.next()) {
        compared = true;
        if !may_alias_segment(xa, xb) {
            return false;
        }
    }
    compared
}

pub(super) fn same_depth_may_alias(a: &str, b: &str) -> bool {
    let mut sa = a.split('/');
    let mut sb = b.split('/');
    loop {
        match (sa.next(), sb.next()) {
            (Some(xa), Some(xb)) => {
                if !may_alias_segment(xa, xb) {
                    return false;
                }
            }
            (None, None) => return true,
            _ => return false,
        }
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::{FileTypeExt, MetadataExt};
        let ft = meta.file_type();
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || ft.is_symlink()
            || ft.is_symlink_dir()
            || ft.is_symlink_file()
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn is_gone_error(err: &io::Error) -> bool {
    if matches!(
        err.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    ) {
        return true;
    }
    #[cfg(windows)]
    if let Some(raw) = err.raw_os_error() {
        return matches!(raw as u32, 2 | 3 | 15 | 267);
    }
    false
}

pub(super) fn validate_repo_root(root: &Path) -> Result<(PathBuf, u64), &'static str> {
    let raw = root.to_str().ok_or(OPERATION_RESTRICTED)?;
    if raw.is_empty()
        || raw.chars().any(char::is_control)
        || !root.is_absolute()
        || root.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(OPERATION_RESTRICTED);
    }
    if cfg!(windows) {
        let s = raw.strip_prefix(r"\\?\").unwrap_or(raw);
        let b = s.as_bytes();
        if s.contains('"')
            || !(b.len() >= 3
                && b[0].is_ascii_alphabetic()
                && b[1] == b':'
                && matches!(b[2], b'\\' | b'/'))
        {
            return Err(OPERATION_RESTRICTED);
        }
    } else if !raw.starts_with('/') {
        return Err(OPERATION_RESTRICTED);
    }
    let raw_meta = fs::symlink_metadata(root).map_err(|_| OPERATION_RESTRICTED)?;
    if !raw_meta.is_dir() || is_symlink_or_reparse(&raw_meta) {
        return Err(OPERATION_RESTRICTED);
    }
    let canon = fs::canonicalize(root).map_err(|_| OPERATION_RESTRICTED)?;
    let (meta, git_meta) = (
        fs::symlink_metadata(&canon).map_err(|_| OPERATION_RESTRICTED)?,
        fs::symlink_metadata(canon.join(".git")).map_err(|_| OPERATION_RESTRICTED)?,
    );
    if !meta.is_dir()
        || is_symlink_or_reparse(&meta)
        || is_symlink_or_reparse(&git_meta)
        || (!git_meta.is_dir() && !git_meta.is_file())
    {
        return Err(OPERATION_RESTRICTED);
    }
    #[cfg(unix)]
    let dev = {
        use std::os::unix::fs::MetadataExt;
        meta.dev()
    };
    #[cfg(not(unix))]
    let dev = 0u64;
    Ok((canon, dev))
}

fn read_dir_names<'a>(
    dir_cache: &'a mut DirCache,
    dir: &Path,
) -> Result<&'a [String], &'static str> {
    let entry = match dir_cache.entry(dir.to_path_buf()) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(v) => {
            let mut list = Vec::new();
            for item in fs::read_dir(dir).map_err(|_| REQUEST_FAILED)? {
                list.push(
                    item.map_err(|_| REQUEST_FAILED)?
                        .file_name()
                        .into_string()
                        .map_err(|_| OPERATION_RESTRICTED)?,
                );
            }
            v.insert(list)
        }
    };
    Ok(entry.as_slice())
}

fn has_nested_git_marker(dir: &Path) -> Result<bool, &'static str> {
    match fs::symlink_metadata(dir.join(".git")) {
        Ok(_) => Ok(true),
        Err(e) if is_gone_error(&e) => Ok(false),
        Err(_) => Err(REQUEST_FAILED),
    }
}

/// Checks whether two repository-relative paths refer to the exact same on-disk
/// directory entry (for example a case-folded alias on Windows/macOS) without
/// treating distinct hard links as the same entry or following symlinks.
pub(super) fn is_same_directory_entry(
    canon_root: &Path,
    rel_a: &str,
    rel_b: &str,
    dir_cache: &mut DirCache,
) -> Result<bool, &'static str> {
    if rel_a == rel_b {
        return Ok(true);
    }
    let segs_a: Vec<&str> = rel_a.split('/').collect();
    let segs_b: Vec<&str> = rel_b.split('/').collect();
    if segs_a.len() != segs_b.len() {
        return Ok(false);
    }

    let mut dir_a = canon_root.to_path_buf();
    let mut dir_b = canon_root.to_path_buf();
    for (&seg_a, &seg_b) in segs_a.iter().zip(segs_b.iter()) {
        let next_a = dir_a.join(seg_a);
        let next_b = dir_b.join(seg_b);
        if seg_a != seg_b {
            let meta_a = match fs::symlink_metadata(&next_a) {
                Ok(m) => m,
                Err(e) if is_gone_error(&e) => return Ok(false),
                Err(_) => return Err(REQUEST_FAILED),
            };
            let meta_b = match fs::symlink_metadata(&next_b) {
                Ok(m) => m,
                Err(e) if is_gone_error(&e) => return Ok(false),
                Err(_) => return Err(REQUEST_FAILED),
            };
            let names = read_dir_names(dir_cache, &dir_a)?;
            let has_a = names.iter().any(|n| n == seg_a);
            let has_b = names.iter().any(|n| n == seg_b);
            if has_a && has_b {
                // Distinct entries in the same directory (including hard links).
                return Ok(false);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta_a.dev() != meta_b.dev() || meta_a.ino() != meta_b.ino() {
                    return Ok(false);
                }
            }
            #[cfg(windows)]
            {
                let link_a = is_symlink_or_reparse(&meta_a);
                let link_b = is_symlink_or_reparse(&meta_b);
                if link_a != link_b {
                    return Ok(false);
                }
                if !link_a {
                    let canon_a = fs::canonicalize(&next_a).map_err(|_| REQUEST_FAILED)?;
                    let canon_b = fs::canonicalize(&next_b).map_err(|_| REQUEST_FAILED)?;
                    if canon_a != canon_b {
                        return Ok(false);
                    }
                } else if seg_a.is_ascii() && seg_b.is_ascii() && seg_a.eq_ignore_ascii_case(seg_b)
                {
                    let alias_count = names
                        .iter()
                        .filter(|n| n.is_ascii() && n.eq_ignore_ascii_case(seg_a))
                        .count();
                    if alias_count != 1
                        || meta_a.file_type() != meta_b.file_type()
                        || meta_a.len() != meta_b.len()
                    {
                        return Ok(false);
                    }
                } else {
                    return Err(OPERATION_RESTRICTED);
                }
            }
            #[cfg(not(any(unix, windows)))]
            {
                let _ = (&meta_a, &meta_b);
                return Err(OPERATION_RESTRICTED);
            }
        }
        dir_a = next_a;
        dir_b = next_b;
    }
    Ok(true)
}

/// Verifies that `rel` exists on disk as a regular file with exact segment
/// spelling, no symlinks or reparse points along the path, no nested `.git`
/// directory in any ancestor, and no case/Unicode aliasing sibling.
pub(super) fn verify_regular_file(
    canon_root: &Path,
    root_dev: u64,
    rel: &str,
    dir_cache: &mut DirCache,
) -> Result<(), &'static str> {
    let _ = root_dev;
    let segs: Vec<&str> = rel.split('/').collect();
    let mut dir = canon_root.to_path_buf();

    for (idx, &seg) in segs.iter().enumerate() {
        let names = read_dir_names(dir_cache, &dir)?;
        let mut exact = false;
        for name in names {
            if name == seg {
                exact = true;
            } else if may_alias_segment(seg, name) {
                return Err(OPERATION_RESTRICTED);
            }
        }
        if !exact {
            return Err(OPERATION_RESTRICTED);
        }
        let next = dir.join(seg);
        let is_last = idx + 1 == segs.len();
        let meta = fs::symlink_metadata(&next).map_err(|_| OPERATION_RESTRICTED)?;
        if is_symlink_or_reparse(&meta) {
            return Err(OPERATION_RESTRICTED);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != root_dev {
                return Err(OPERATION_RESTRICTED);
            }
        }
        if is_last {
            if !meta.is_file() {
                return Err(OPERATION_RESTRICTED);
            }
        } else {
            if !meta.is_dir() {
                return Err(OPERATION_RESTRICTED);
            }
            if has_nested_git_marker(&next)? {
                return Err(OPERATION_RESTRICTED);
            }
        }
        let canon = fs::canonicalize(&next).map_err(|_| OPERATION_RESTRICTED)?;
        let Ok(rel_c) = canon.strip_prefix(canon_root) else {
            return Err(OPERATION_RESTRICTED);
        };
        let mut comps = rel_c.components();
        if !segs[..=idx]
            .iter()
            .all(|&s| matches!(comps.next(), Some(Component::Normal(os)) if os.to_str() == Some(s)))
            || comps.next().is_some()
        {
            return Err(OPERATION_RESTRICTED);
        }
        dir = next;
    }
    Ok(())
}

/// Inspects what currently occupies a deleted path on disk without following symlinks.
pub(super) fn inspect_deleted_disk_kind(
    canon_root: &Path,
    rel: &str,
) -> Result<DeletedDiskKind, &'static str> {
    let segs: Vec<&str> = rel.split('/').collect();
    let mut cur = canon_root.to_path_buf();
    for (idx, &seg) in segs.iter().enumerate() {
        cur.push(seg);
        let meta = match fs::symlink_metadata(&cur) {
            Ok(m) => m,
            Err(e) if is_gone_error(&e) => return Ok(DeletedDiskKind::Missing),
            Err(_) => return Err(OPERATION_RESTRICTED),
        };
        if idx + 1 < segs.len() {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Ok(DeletedDiskKind::AncestorBlocked);
            }
            continue;
        }
        if is_symlink_or_reparse(&meta) {
            return Ok(DeletedDiskKind::NonDirectory);
        }
        return Ok(if meta.is_dir() {
            DeletedDiskKind::Directory
        } else {
            DeletedDiskKind::NonDirectory
        });
    }
    Ok(DeletedDiskKind::Missing)
}

/// Verifies a path expected to be absent on disk for a simple deleted commit:
/// rejects non-absent entries and ambiguous case/Unicode aliases on disk.
pub(super) fn verify_absent_for_commit(
    canon_root: &Path,
    root_dev: u64,
    rel: &str,
    dir_cache: &mut DirCache,
) -> Result<(), &'static str> {
    let _ = root_dev;
    let segs: Vec<&str> = rel.split('/').collect();
    let mut dir = canon_root.to_path_buf();

    for (idx, &seg) in segs.iter().enumerate() {
        let names = read_dir_names(dir_cache, &dir)?;
        let mut exact = false;
        for name in names {
            if name == seg {
                exact = true;
            } else if may_alias_segment(seg, name) {
                return Err(OPERATION_RESTRICTED);
            }
        }
        let next = dir.join(seg);
        let is_last = idx + 1 == segs.len();
        if !exact {
            if matches!(fs::symlink_metadata(&next), Err(e) if is_gone_error(&e)) {
                return Ok(());
            }
            return Err(OPERATION_RESTRICTED);
        }
        if is_last {
            return Err(OPERATION_RESTRICTED);
        }
        let meta = fs::symlink_metadata(&next).map_err(|_| OPERATION_RESTRICTED)?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(OPERATION_RESTRICTED);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.dev() != root_dev {
                return Err(OPERATION_RESTRICTED);
            }
        }
        if has_nested_git_marker(&next)? {
            return Err(OPERATION_RESTRICTED);
        }
        dir = next;
    }
    Ok(())
}

/// Checks whether restoring or committing against `target_path` (a rename's
/// `oldPath` or a deleted file's path) would collide with any unselected file,
/// symlink, reparse point, nested repository, or directory on disk.
pub(super) fn inspect_target_occupancy(
    canon_root: &Path,
    root_dev: u64,
    target_path: &str,
    selected: &SelectedNonDeleted<'_>,
    dir_cache: &mut DirCache,
) -> Result<TargetOccupancy, &'static str> {
    let _ = root_dev;
    let segs: Vec<&str> = target_path.split('/').collect();
    let mut dir = canon_root.to_path_buf();
    let mut actual_parts: Vec<String> = Vec::with_capacity(segs.len());

    for (idx, &seg) in segs.iter().enumerate() {
        let next_probe = dir.join(seg);
        let meta = match fs::symlink_metadata(&next_probe) {
            Ok(m) => m,
            Err(e) if is_gone_error(&e) => {
                let names = read_dir_names(dir_cache, &dir)?;
                if names
                    .iter()
                    .any(|n| (!n.is_ascii() || !seg.is_ascii()) && may_alias_segment(seg, n))
                {
                    return Ok(TargetOccupancy::Restricted);
                }
                return Ok(TargetOccupancy::Safe);
            }
            Err(_) => return Ok(TargetOccupancy::Restricted),
        };

        let actual_seg = {
            let names = read_dir_names(dir_cache, &dir)?;
            if names.iter().any(|n| n == seg) {
                Some(seg.to_owned())
            } else {
                let mut matches: Vec<String> = names
                    .iter()
                    .filter(|n| may_alias_segment(seg, n))
                    .cloned()
                    .collect();
                if matches.len() == 1 {
                    matches.pop()
                } else {
                    let probe_rel = if actual_parts.is_empty() {
                        seg.to_owned()
                    } else {
                        format!("{}/{seg}", actual_parts.join("/"))
                    };
                    let mut resolved: Option<String> = None;
                    for cand in matches {
                        let cand_rel = if actual_parts.is_empty() {
                            cand.clone()
                        } else {
                            format!("{}/{cand}", actual_parts.join("/"))
                        };
                        if is_same_directory_entry(canon_root, &probe_rel, &cand_rel, dir_cache)? {
                            resolved = Some(cand);
                            break;
                        }
                    }
                    resolved
                }
            }
        };
        let Some(actual_seg) = actual_seg else {
            return Ok(TargetOccupancy::Restricted);
        };

        let next = dir.join(&actual_seg);
        actual_parts.push(actual_seg);
        let actual_rel = actual_parts.join("/");
        let is_last = idx + 1 == segs.len();

        if !is_last {
            if is_symlink_or_reparse(&meta) {
                return Ok(
                    if selected.is_covered(canon_root, &actual_rel, dir_cache)? {
                        TargetOccupancy::Restricted
                    } else {
                        TargetOccupancy::Occupied
                    },
                );
            }
            if !meta.is_dir() {
                return Ok(
                    if selected.is_covered(canon_root, &actual_rel, dir_cache)? {
                        TargetOccupancy::Safe
                    } else {
                        TargetOccupancy::Occupied
                    },
                );
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.dev() != root_dev {
                    return Ok(TargetOccupancy::Restricted);
                }
            }
            if has_nested_git_marker(&next)? {
                return Ok(TargetOccupancy::Occupied);
            }
            dir = next;
            continue;
        }

        if is_symlink_or_reparse(&meta) {
            return Ok(
                if selected.is_covered(canon_root, &actual_rel, dir_cache)? {
                    TargetOccupancy::Restricted
                } else {
                    TargetOccupancy::Occupied
                },
            );
        }
        if meta.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.dev() != root_dev {
                    return Ok(TargetOccupancy::Restricted);
                }
            }
            return check_dir_descendants_covered(
                canon_root,
                root_dev,
                &next,
                &actual_rel,
                selected,
                dir_cache,
                0,
            );
        }
        if meta.is_file() {
            return Ok(
                if selected.is_covered(canon_root, &actual_rel, dir_cache)? {
                    TargetOccupancy::Safe
                } else {
                    TargetOccupancy::Occupied
                },
            );
        }
        return Ok(TargetOccupancy::Occupied);
    }

    Ok(TargetOccupancy::Safe)
}

fn check_dir_descendants_covered(
    canon_root: &Path,
    root_dev: u64,
    dir_path: &Path,
    dir_rel: &str,
    selected: &SelectedNonDeleted<'_>,
    dir_cache: &mut DirCache,
    depth: usize,
) -> Result<TargetOccupancy, &'static str> {
    let _ = root_dev;
    if depth >= MAX_DIR_DEPTH {
        return Ok(TargetOccupancy::Restricted);
    }
    if has_nested_git_marker(dir_path)? {
        return Ok(TargetOccupancy::Occupied);
    }
    let read = match fs::read_dir(dir_path) {
        Ok(it) => it,
        Err(_) => return Ok(TargetOccupancy::Restricted),
    };
    let mut empty = true;
    let mut saw_delegate = false;

    for entry in read {
        empty = false;
        let Ok(entry) = entry else {
            return Ok(TargetOccupancy::Restricted);
        };
        let Ok(name) = entry.file_name().into_string() else {
            // Non-UTF-8 child cannot be covered by valid UTF-8 selection paths.
            return Ok(TargetOccupancy::Occupied);
        };
        let child_path = dir_path.join(&name);
        let child_rel = format!("{dir_rel}/{name}");
        let meta = match fs::symlink_metadata(&child_path) {
            Ok(m) => m,
            Err(_) => return Ok(TargetOccupancy::Restricted),
        };
        if is_symlink_or_reparse(&meta) {
            if selected.is_covered(canon_root, &child_rel, dir_cache)? {
                saw_delegate = true;
                continue;
            }
            return Ok(TargetOccupancy::Occupied);
        }
        if meta.is_dir() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.dev() != root_dev {
                    return Ok(TargetOccupancy::Occupied);
                }
            }
            match check_dir_descendants_covered(
                canon_root,
                root_dev,
                &child_path,
                &child_rel,
                selected,
                dir_cache,
                depth + 1,
            )? {
                TargetOccupancy::Occupied => return Ok(TargetOccupancy::Occupied),
                TargetOccupancy::Restricted => saw_delegate = true,
                TargetOccupancy::CoveredDirectory | TargetOccupancy::Safe => {}
            }
            continue;
        }
        if meta.is_file() {
            if !selected.is_covered(canon_root, &child_rel, dir_cache)? {
                return Ok(TargetOccupancy::Occupied);
            }
            continue;
        }
        return Ok(TargetOccupancy::Occupied);
    }

    if empty {
        // An empty directory cannot appear in git status, so it is never covered.
        return Ok(TargetOccupancy::Occupied);
    }
    if saw_delegate {
        Ok(TargetOccupancy::Restricted)
    } else {
        Ok(TargetOccupancy::CoveredDirectory)
    }
}

/// Guards against index-only directory/file conflicts and dual-case staged aliases
/// that `git restore --source=HEAD --staged` would otherwise silently drop.
pub(super) fn has_index_df_conflict(
    canon_root: &Path,
    target_path: &str,
    porcelain: &PorcelainState<'_>,
    selected: &SelectedNonDeleted<'_>,
    dir_cache: &mut DirCache,
) -> Result<bool, &'static str> {
    let target_segs: Vec<&str> = target_path.split('/').collect();

    for &staged in &porcelain.staged_added {
        if selected.exact.contains(staged) {
            continue;
        }
        if staged == target_path {
            return Ok(true);
        }
        let staged_segs: Vec<&str> = staged.split('/').collect();
        if staged_segs.len() < target_segs.len() {
            let prefix = target_segs[..staged_segs.len()].join("/");
            if staged == prefix {
                return Ok(true);
            }
            if same_depth_may_alias(staged, &prefix)
                && (cfg!(windows)
                    || is_same_directory_entry(canon_root, staged, &prefix, dir_cache)?)
            {
                return Ok(true);
            }
        } else if target_segs.len() < staged_segs.len() {
            let prefix = staged_segs[..target_segs.len()].join("/");
            if target_path == prefix {
                return Ok(true);
            }
            if same_depth_may_alias(target_path, &prefix)
                && (cfg!(windows)
                    || is_same_directory_entry(canon_root, target_path, &prefix, dir_cache)?)
            {
                return Ok(true);
            }
        } else if same_depth_may_alias(target_path, staged) {
            if cfg!(windows)
                && target_path.is_ascii()
                && staged.is_ascii()
                && target_path.eq_ignore_ascii_case(staged)
            {
                return Ok(true);
            }
            if is_same_directory_entry(canon_root, target_path, staged, dir_cache)? {
                return Ok(true);
            }
        }
    }

    Ok(false)
}
