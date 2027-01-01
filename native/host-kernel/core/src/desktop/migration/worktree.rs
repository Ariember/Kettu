//! Strictly read-only Git worktree auto-attribution.
//!
//! Inspects `.git` pointer files, `commondir`, and `HEAD` directly on disk
//! without spawning `git` or mutating `.git`.
//! Mirrors `src/agent-host/session-import/worktree-attribution.ts`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

use super::contract::{normalize_local_path, path_key};

const MAX_WALK_DEPTH: usize = 24;
const MAX_DOT_GIT_BYTES: usize = 4_096;
const MAX_PACKED_REFS_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeAttribution {
    pub cwd_exists: bool,
    pub attributed_project_path: String,
    pub worktree_path: Option<String>,
    pub branch: Option<String>,
    pub head_oid: Option<String>,
    pub external_worktree: bool,
}

fn is_commit_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Option<(String, bool)> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file: File = opts.open(path).ok()?;
    let mut buf = Vec::new();
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    Some((text, truncated))
}

fn first_complete_line(read: Option<(String, bool)>) -> Option<String> {
    let (text, truncated) = read?;
    if truncated && !text.contains('\n') {
        return None;
    }
    let clean = text.trim_start_matches('\u{feff}');
    let first = clean.split('\n').next()?.trim_end_matches('\r').trim();
    if first.is_empty() {
        None
    } else {
        Some(first.to_owned())
    }
}

fn parse_dot_git_pointer(line: &str) -> Option<String> {
    let rest = line.strip_prefix("gitdir:")?;
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn resolve_git_path(base: &Path, pointer: &str) -> PathBuf {
    let target = Path::new(pointer);
    if target.is_absolute() {
        target.to_path_buf()
    } else {
        base.join(target)
    }
}

fn is_worktree_git_dir(git_dir: &Path) -> bool {
    let s = git_dir.to_string_lossy().replace('\\', "/");
    let trimmed = s.trim_end_matches('/');
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.rfind("/worktrees/") {
        let after = &trimmed[pos + "/worktrees/".len()..];
        return !after.is_empty() && !after.contains('/');
    }
    false
}

fn resolve_ref_oid(common_git_dir: &Path, ref_name: &str) -> Option<String> {
    let mut loose = common_git_dir.to_path_buf();
    for seg in ref_name.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        loose.push(seg);
    }
    if let Some((text, truncated)) = read_bounded_file(&loose, 256)
        && !truncated
    {
        let trimmed = text.trim();
        if is_commit_oid(trimmed) {
            return Some(trimmed.to_ascii_lowercase());
        }
    }
    let (packed, truncated) =
        read_bounded_file(&common_git_dir.join("packed-refs"), MAX_PACKED_REFS_BYTES)?;
    let mut lines: Vec<&str> = packed.lines().collect();
    if truncated {
        lines.pop();
    }
    for line in lines {
        if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((oid, name)) = line.split_once(' ')
            && name.trim() == ref_name
            && is_commit_oid(oid.trim())
        {
            return Some(oid.trim().to_ascii_lowercase());
        }
    }
    None
}

fn read_head_info(git_dir: &Path, common_git_dir: &Path) -> (Option<String>, Option<String>) {
    let Some(first) = first_complete_line(read_bounded_file(&git_dir.join("HEAD"), 512)) else {
        return (None, None);
    };
    if let Some(rest) = first
        .strip_prefix("ref:")
        .or_else(|| first.strip_prefix("REF:"))
    {
        let ref_name = rest.trim();
        let branch = ref_name
            .strip_prefix("refs/heads/")
            .unwrap_or(ref_name)
            .to_owned();
        let head_oid = resolve_ref_oid(common_git_dir, ref_name);
        return (
            if branch.is_empty() {
                None
            } else {
                Some(branch)
            },
            head_oid,
        );
    }
    if is_commit_oid(&first) {
        return (None, Some(first.to_ascii_lowercase()));
    }
    (None, None)
}

fn to_clean_string(path: &Path, is_windows: bool) -> String {
    normalize_local_path(&path.to_string_lossy(), is_windows)
}

/// Resolves the main repository root and checked-out branch for `raw_cwd`
/// strictly read-only without spawning `git`.
pub fn attribute_directory(raw_cwd: &str, is_windows: bool) -> WorktreeAttribution {
    let normalized = normalize_local_path(raw_cwd.trim(), is_windows);
    let cwd_exists = !normalized.is_empty()
        && fs::metadata(Path::new(&normalized)).is_ok_and(|meta| meta.is_dir());
    if !cwd_exists {
        return WorktreeAttribution {
            cwd_exists: false,
            attributed_project_path: normalized,
            worktree_path: None,
            branch: None,
            head_oid: None,
            external_worktree: false,
        };
    }

    let canonical_cwd_path =
        fs::canonicalize(Path::new(&normalized)).unwrap_or_else(|_| PathBuf::from(&normalized));
    let canonical_cwd = to_clean_string(&canonical_cwd_path, is_windows);
    let mut current = canonical_cwd_path;
    let mut visited = HashSet::new();

    for _ in 0..MAX_WALK_DEPTH {
        let cur_key = path_key(&current.to_string_lossy(), is_windows);
        if !visited.insert(cur_key) {
            break;
        }
        let dot_git = current.join(".git");
        let meta = fs::symlink_metadata(&dot_git).ok();
        if let Some(m) = meta {
            if m.is_dir() {
                let (branch, head_oid) = read_head_info(&dot_git, &dot_git);
                return WorktreeAttribution {
                    cwd_exists: true,
                    attributed_project_path: canonical_cwd,
                    worktree_path: None,
                    branch,
                    head_oid,
                    external_worktree: false,
                };
            }
            if m.is_file() {
                let Some(line) =
                    first_complete_line(read_bounded_file(&dot_git, MAX_DOT_GIT_BYTES))
                else {
                    break;
                };
                let Some(pointer) = parse_dot_git_pointer(&line) else {
                    break;
                };
                let git_dir = resolve_git_path(&current, &pointer);
                let commondir_target =
                    first_complete_line(read_bounded_file(&git_dir.join("commondir"), 1024));
                let looks_like_worktree =
                    commondir_target.is_some() || is_worktree_git_dir(&git_dir);
                if !looks_like_worktree {
                    let (branch, head_oid) = read_head_info(&git_dir, &git_dir);
                    return WorktreeAttribution {
                        cwd_exists: true,
                        attributed_project_path: canonical_cwd,
                        worktree_path: None,
                        branch,
                        head_oid,
                        external_worktree: false,
                    };
                }
                let common_git_dir = if let Some(ref target) = commondir_target {
                    resolve_git_path(&git_dir, target)
                } else {
                    git_dir
                        .parent()
                        .and_then(Path::parent)
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| git_dir.clone())
                };
                let canonical_common = fs::canonicalize(&common_git_dir).unwrap_or(common_git_dir);
                let main_repo_root = if canonical_common
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(".git"))
                {
                    canonical_common
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| canonical_common.clone())
                } else {
                    canonical_common.clone()
                };
                let canonical_main = fs::canonicalize(&main_repo_root).unwrap_or(main_repo_root);
                let (branch, head_oid) = read_head_info(&git_dir, &canonical_common);
                return WorktreeAttribution {
                    cwd_exists: true,
                    attributed_project_path: to_clean_string(&canonical_main, is_windows),
                    worktree_path: Some(to_clean_string(&current, is_windows)),
                    branch,
                    head_oid,
                    external_worktree: true,
                };
            }
        }
        let Some(parent) = current.parent() else {
            break;
        };
        if parent == current {
            break;
        }
        current = parent.to_path_buf();
    }

    WorktreeAttribution {
        cwd_exists: true,
        attributed_project_path: canonical_cwd,
        worktree_path: None,
        branch: None,
        head_oid: None,
        external_worktree: false,
    }
}

#[derive(Default)]
pub struct WorktreeAttributor {
    cache: HashMap<String, WorktreeAttribution>,
}

impl WorktreeAttributor {
    pub fn attribute(&mut self, raw_cwd: &str, is_windows: bool) -> WorktreeAttribution {
        let key = path_key(raw_cwd, is_windows);
        if let Some(cached) = self.cache.get(&key) {
            return cached.clone();
        }
        let attr = attribute_directory(raw_cwd, is_windows);
        self.cache.insert(key, attr.clone());
        attr
    }
}
