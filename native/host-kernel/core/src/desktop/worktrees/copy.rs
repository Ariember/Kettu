//! Hardened local untracked file copying (`.worktreeinclude` + project `copy` entries)
//! for new and retried worktrees.
//!
//! Mirrors `native/host-kernel/src/worktrees/copy.rs` with strict realpath containment on
//! both source reads and component-by-component worktree directory creation.

use crate::worktree_fs::copy_file_excl;
use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

use super::git_inspect::{COMMAND_TIMEOUT, run_git};
use super::paths::{
    canonicalize_clean, cmp_utf16, dirname_for_platform, is_absolute_for_platform, is_inside,
    is_symlink_or_junction, join_path, resolve_path, resolve_relative, strip_windows_prefix,
};

const INCLUDE_FILE: &str = ".worktreeinclude";

fn parse_worktree_include(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).trim())
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

fn check_include_entry(entry: &str, is_windows: bool) -> Result<String, &'static str> {
    if entry.contains('\0') {
        return Err("contains a NUL character");
    }
    if entry.bytes().any(|b| matches!(b, b'*' | b'?' | b'[')) {
        return Err("globs are not supported");
    }
    let slashed = if is_windows {
        entry.replace('\\', "/")
    } else {
        entry.to_owned()
    };
    if is_absolute_for_platform(entry, is_windows) || slashed.starts_with('/') {
        return Err("absolute paths are not allowed");
    }
    if is_windows && slashed.contains(':') {
        return Err("contains ':'");
    }
    let parts: Vec<&str> = slashed
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    if parts.contains(&"..") {
        return Err("'..' is not allowed");
    }
    if parts.is_empty() {
        return Err("names the project itself");
    }
    if parts[0].eq_ignore_ascii_case(".git") {
        return Err("names git metadata");
    }
    Ok(parts.join("/"))
}

fn join_rel(root: &str, rel: &str, is_windows: bool) -> String {
    if rel.is_empty() {
        return root.to_owned();
    }
    let mut out = root.to_owned();
    for part in rel.split('/') {
        out = join_path(&out, part, is_windows);
    }
    out
}

fn is_missing_error(err: &io::Error) -> bool {
    matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn list_tracked_files(source_repo: &str, candidates: &[String]) -> Result<HashSet<String>, String> {
    if candidates.is_empty() {
        return Ok(HashSet::new());
    }
    let mut args = vec!["ls-files", "-z", "--"];
    for c in candidates {
        args.push(c.as_str());
    }
    let out = run_git(Path::new(source_repo), &args, COMMAND_TIMEOUT)
        .map_err(|code| format!("Could not query tracked files ({code})"))?;
    if !out.ok() {
        return Err(format!(
            "Could not query tracked files: {}",
            out.stderr.trim()
        ));
    }
    Ok(out
        .stdout
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .collect())
}

struct CopyContext<'a> {
    is_windows: bool,
    project: String,
    worktree: String,
    tracked: &'a HashSet<String>,
    copied: Vec<String>,
}

/// Copies untracked local files listed in `.worktreeinclude` and `extra` from `source_repo`
/// into `worktree_path`. Skips tracked, missing, escaping, or already-existing files.
pub(super) fn copy_local_files(
    source_repo: &str,
    worktree_path: &str,
    extra: &[String],
    is_windows: bool,
) -> Result<Vec<String>, String> {
    let include_path = join_path(source_repo, INCLUDE_FILE, is_windows);
    let mut entries = match fs::read_to_string(&include_path) {
        Ok(content) => parse_worktree_include(&content),
        Err(err) if is_missing_error(&err) => Vec::new(),
        Err(err) => return Err(format!("Could not read .worktreeinclude: {err}")),
    };
    entries.extend(extra.iter().cloned());
    if entries.is_empty() {
        return Ok(Vec::new());
    }

    let project_canon = canonicalize_clean(source_repo, is_windows)
        .unwrap_or_else(|| resolve_path(source_repo, is_windows));
    let worktree_canon = canonicalize_clean(worktree_path, is_windows)
        .unwrap_or_else(|| resolve_path(worktree_path, is_windows));

    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for entry in entries {
        let Ok(rel) = check_include_entry(&entry, is_windows) else {
            continue;
        };
        if !seen.insert(rel.clone()) {
            continue;
        }
        let source = join_rel(&project_canon, &rel, is_windows);
        let real = match fs::canonicalize(&source) {
            Ok(path) => {
                let raw = path.to_string_lossy().into_owned();
                if is_windows {
                    strip_windows_prefix(&raw).to_owned()
                } else {
                    raw
                }
            }
            Err(err) if is_missing_error(&err) => continue,
            Err(err) => return Err(format!("Could not resolve copy source: {err}")),
        };
        if !is_inside(&real, &project_canon, is_windows) {
            continue;
        }
        candidates.push(rel);
    }

    if candidates.is_empty() {
        return Ok(Vec::new());
    }

    let tracked = list_tracked_files(&project_canon, &candidates)?;
    let mut ctx = CopyContext {
        is_windows,
        project: project_canon,
        worktree: worktree_canon,
        tracked: &tracked,
        copied: Vec::new(),
    };
    for rel in &candidates {
        copy_node(&mut ctx, rel).map_err(|err| format!("Could not copy local file: {err}"))?;
    }
    Ok(ctx.copied)
}

fn ensure_directory(ctx: &CopyContext<'_>, rel: &str) -> io::Result<bool> {
    if rel.is_empty() {
        return Ok(true);
    }
    let mut current = ctx.worktree.clone();
    for part in rel.split('/') {
        current = join_path(&current, part, ctx.is_windows);
        let p = Path::new(&current);
        match fs::symlink_metadata(p) {
            Ok(meta) => {
                if is_symlink_or_junction(p, &meta) || !meta.is_dir() {
                    return Ok(false);
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::create_dir(p)?;
            }
            Err(err) => return Err(err),
        }
        let Some(real) = canonicalize_clean(&current, ctx.is_windows) else {
            return Ok(false);
        };
        if !is_inside(&real, &ctx.worktree, ctx.is_windows) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn copy_node(ctx: &mut CopyContext<'_>, rel: &str) -> io::Result<()> {
    let source_str = join_rel(&ctx.project, rel, ctx.is_windows);
    let target_str = join_rel(&ctx.worktree, rel, ctx.is_windows);
    let source = Path::new(&source_str);
    let target = Path::new(&target_str);
    let stats = fs::symlink_metadata(source)?;

    if is_symlink_or_junction(source, &stats) {
        return copy_link(ctx, rel, source, target);
    }

    if stats.is_dir() {
        if !ensure_directory(ctx, rel)? {
            return Ok(());
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            names.push(name);
        }
        names.sort_by(|a, b| cmp_utf16(a, b));
        for name in names {
            let child_rel = format!("{rel}/{name}");
            copy_node(ctx, &child_rel)?;
        }
        return Ok(());
    }

    if !stats.is_file() || ctx.tracked.contains(rel) {
        return Ok(());
    }

    let parent = match rel.rfind('/') {
        Some(idx) => &rel[..idx],
        None => "",
    };
    if !ensure_directory(ctx, parent)? {
        return Ok(());
    }

    match copy_file_excl(source, target) {
        Ok(()) => {
            ctx.copied.push(rel.to_owned());
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

fn copy_link(ctx: &mut CopyContext<'_>, rel: &str, source: &Path, target: &Path) -> io::Result<()> {
    let Ok(resolved_pb) = fs::canonicalize(source) else {
        return Ok(());
    };
    let resolved_raw = resolved_pb.to_string_lossy().into_owned();
    let resolved = if ctx.is_windows {
        strip_windows_prefix(&resolved_raw).to_owned()
    } else {
        resolved_raw
    };
    if !is_inside(&resolved, &ctx.project, ctx.is_windows) {
        return Ok(());
    }

    let link_target = fs::read_link(source)?;
    let link_text_raw = link_target.to_string_lossy().into_owned();
    let link_text = if ctx.is_windows {
        strip_windows_prefix(&link_text_raw).to_owned()
    } else {
        link_text_raw
    };
    let target_str = target.to_string_lossy();
    let target_dir = dirname_for_platform(&target_str, ctx.is_windows);
    let lexical = resolve_relative(&target_dir, &link_text, ctx.is_windows);
    if is_absolute_for_platform(&link_text, ctx.is_windows)
        || !is_inside(&lexical, &ctx.worktree, ctx.is_windows)
    {
        return Ok(());
    }

    let parent = match rel.rfind('/') {
        Some(idx) => &rel[..idx],
        None => "",
    };
    if !ensure_directory(ctx, parent)? {
        return Ok(());
    }

    let target_is_dir = fs::metadata(&resolved_pb).is_ok_and(|meta| meta.is_dir());
    let res = create_relative_symlink(&link_text, target, target_is_dir);
    match res {
        Ok(()) => {
            ctx.copied.push(rel.to_owned());
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(err) if is_symlink_privilege_error(&err) => Ok(()),
        Err(err) => Err(err),
    }
}

fn create_relative_symlink(link_text: &str, target: &Path, target_is_dir: bool) -> io::Result<()> {
    #[cfg(unix)]
    {
        let _ = target_is_dir;
        std::os::unix::fs::symlink(link_text, target)
    }
    #[cfg(windows)]
    {
        if target_is_dir {
            std::os::windows::fs::symlink_dir(link_text, target)
        } else {
            std::os::windows::fs::symlink_file(link_text, target)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (link_text, target, target_is_dir);
        Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "symlinks unsupported",
        ))
    }
}

fn is_symlink_privilege_error(err: &io::Error) -> bool {
    if err.kind() == ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(1314 | 5)) {
        return true;
    }
    false
}
