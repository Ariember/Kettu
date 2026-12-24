//! Multi-repository task-folder filesystem operations:
//! - sharing plain project root entries (POSIX symlinks, Windows NTFS directory junctions, and
//!   bounded materialization of lightweight agent config/skills directories)
//! - counting unique extra files inside a container outside its child repositories
//! - safe container removal without traversing symlinks or junctions

use crate::host_paths::{canonicalize_path, is_inside, join_path, path_key, resolve_path};
use crate::js_text::cmp_utf16;
use crate::process_status::os_error_code;
use crate::worktrees::copy::copy_file_excl;
use crate::worktrees::{
    folder_name, inside_root, is_symlink_or_junction, relative_segments_inside, same_path,
    unlink_link_entry, validate_platform,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

const MAX_SHARE_DEPTH: usize = 2;
const MAX_CONTAINER_EXTRA_FILES: usize = 10_000;
const COMPARE_CHUNK_BYTES: usize = 64 * 1024;
const DEFAULT_AGENT_DIR_MAX_BYTES: u64 = 10 * 1024 * 1024;
const DEFAULT_AGENT_DIR_MAX_FILES: usize = 500;
const DEFAULT_AGENT_DIR_MAX_DEPTH: usize = 16;

const LIGHTWEIGHT_AGENT_CONFIG_DIRS: &[&str] = &[
    ".agents",
    ".agent",
    ".claude",
    ".opencode",
    ".codex",
    ".gemini",
    ".kilo",
    ".deveco",
    ".cursor",
    ".qwen",
    ".pi",
    ".grok",
    ".factory",
    ".kimi",
    ".qoder",
    ".codebuddy",
    ".cline",
    ".windsurf",
    ".vibe",
];

fn is_copied(name: &str, win_share_mode: bool) -> bool {
    if !win_share_mode {
        return name == ".agents";
    }
    LIGHTWEIGHT_AGENT_CONFIG_DIRS
        .iter()
        .any(|dir| name.eq_ignore_ascii_case(dir))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentDirCopyLimitsInput {
    #[serde(default)]
    pub(crate) max_bytes: Option<u64>,
    #[serde(default)]
    pub(crate) max_files: Option<usize>,
    #[serde(default)]
    pub(crate) max_depth: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
struct ResolvedAgentDirCopyLimits {
    max_bytes: u64,
    max_files: usize,
    max_depth: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SharePlainEntriesInput {
    pub(crate) source_dir: String,
    pub(crate) target_dir: String,
    #[serde(default)]
    pub(crate) repository_roots: Vec<String>,
    pub(crate) platform: String,
    #[serde(default)]
    pub(crate) share_mode: Option<String>,
    #[serde(default)]
    pub(crate) agent_dir_copy_limits: Option<AgentDirCopyLimitsInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AgentDirCopy {
    path: String,
    source: String,
    digest: String,
}

// Match digestOf in agent-copies.ts, including JSON quoting and UTF-16 ordering.
// Never follow a link or hash more data than the copy budget permits.
fn agent_digest(root: &Path) -> Option<String> {
    let mut stack = vec![(root.to_path_buf(), String::new())];
    let mut remaining = DEFAULT_AGENT_DIR_MAX_BYTES;
    let mut lines = Vec::new();
    while let Some((dir, prefix)) = stack.pop() {
        for entry in fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).ok()?;
            if is_symlink_or_junction(&path, &meta) {
                continue;
            }
            let name = format!("{prefix}{}", entry.file_name().to_str()?);
            if meta.is_dir() {
                stack.push((path, format!("{name}/")));
            } else if meta.is_file() {
                if lines.len() >= DEFAULT_AGENT_DIR_MAX_FILES || meta.len() > remaining {
                    return None;
                }
                let mut hash = Sha256::new();
                let bytes =
                    io::copy(&mut File::open(path).ok()?.take(remaining + 1), &mut hash).ok()?;
                remaining = remaining.checked_sub(bytes)?;
                lines.push(format!(
                    "{:x} {}",
                    hash.finalize(),
                    serde_json::to_string(&name).ok()?
                ));
            }
        }
    }
    lines.sort_by(|a, b| cmp_utf16(a, b));
    Some(format!("{:x}", Sha256::digest(lines.join("\n").as_bytes())))
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SharePlainEntriesOutput {
    pub(crate) linked: Vec<String>,
    pub(crate) copied: Vec<String>,
    pub(crate) failed: Vec<String>,
    pub(crate) agent_copies: Vec<AgentDirCopy>,
    pub(crate) warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SharedRootInput {
    pub(crate) source_dir: String,
    pub(crate) target_dir: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CountExtraFilesInput {
    pub(crate) container_root: String,
    #[serde(default)]
    pub(crate) repository_paths: Vec<String>,
    pub(crate) platform: String,
    #[serde(default)]
    pub(crate) shared_root: Option<SharedRootInput>,
    #[serde(default)]
    pub(crate) agent_copies: Vec<AgentDirCopy>,
    #[serde(default)]
    pub(crate) share_mode: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CountExtraFilesOutput {
    count: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoveContainerSafelyInput {
    pub(crate) container_root: String,
    pub(crate) platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoveContainerSafelyOutput {
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_message: Option<String>,
}

pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "worktrees.sharePlainEntries" => {
            let req: SharePlainEntriesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = share_plain_entries(&req, is_windows)?;
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.countContainerExtraFiles" => {
            let req: CountExtraFilesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = CountExtraFilesOutput {
                count: count_container_extra_files(&req, is_windows)?,
            };
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.removeContainerSafely" => {
            let req: RemoveContainerSafelyInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            validate_platform(&req.platform)?;
            let out = remove_container_safely(&req);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        _ => Err(format!(
            "unsupported worktrees task-folder operation: {method}"
        )),
    }
}

fn parse_share_mode(raw: Option<&str>, is_windows: bool) -> Result<bool, String> {
    match raw {
        None => Ok(is_windows),
        Some("win32") => Ok(true),
        Some("posix") => Ok(false),
        Some(other) => Err(format!("unsupported shareMode: {other}")),
    }
}

pub(crate) fn share_plain_entries(
    req: &SharePlainEntriesInput,
    is_windows: bool,
) -> Result<SharePlainEntriesOutput, String> {
    let win_share_mode = parse_share_mode(req.share_mode.as_deref(), is_windows)?;
    let limits = ResolvedAgentDirCopyLimits {
        max_bytes: req
            .agent_dir_copy_limits
            .as_ref()
            .and_then(|l| l.max_bytes)
            .unwrap_or(DEFAULT_AGENT_DIR_MAX_BYTES),
        max_files: req
            .agent_dir_copy_limits
            .as_ref()
            .and_then(|l| l.max_files)
            .unwrap_or(DEFAULT_AGENT_DIR_MAX_FILES),
        max_depth: req
            .agent_dir_copy_limits
            .as_ref()
            .and_then(|l| l.max_depth)
            .unwrap_or(DEFAULT_AGENT_DIR_MAX_DEPTH),
    };
    let canonical_project_root = canonicalize_path(&req.source_dir, is_windows)
        .unwrap_or_else(|| resolve_path(&req.source_dir, "", is_windows));
    let mut out = SharePlainEntriesOutput::default();
    share_dir_entries(
        &req.source_dir,
        &req.target_dir,
        &canonical_project_root,
        &req.repository_roots,
        is_windows,
        win_share_mode,
        limits,
        0,
        &mut out,
    );
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn share_dir_entries(
    source_dir: &str,
    target_dir: &str,
    canonical_project_root: &str,
    repository_roots: &[String],
    is_windows: bool,
    win_share_mode: bool,
    limits: ResolvedAgentDirCopyLimits,
    depth: usize,
    out: &mut SharePlainEntriesOutput,
) {
    let entries = match fs::read_dir(source_dir) {
        Ok(iter) => iter,
        Err(err) => {
            out.warnings.push(format!(
                "Could not read plain folder {source_dir} for sharing: {}",
                os_error_code(&err)
            ));
            out.failed.push(source_dir.to_string());
            return;
        }
    };
    if let Err(err) = fs::create_dir_all(target_dir) {
        out.warnings.push(format!(
            "Could not create target folder {target_dir} for sharing: {}",
            os_error_code(&err)
        ));
        out.failed.push(source_dir.to_string());
        return;
    }

    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let src = join_path(source_dir, &name, is_windows);
        let dst = join_path(target_dir, &name, is_windows);
        let src_path = Path::new(&src);
        let Ok(lmeta) = fs::symlink_metadata(src_path) else {
            continue;
        };
        let is_link = is_symlink_or_junction(src_path, &lmeta);
        let is_dir = !is_link && lmeta.is_dir();
        let is_file = !is_link && lmeta.is_file();

        // Never link any project Git repository itself or anything inside one, including unselected
        // or unborn nested repositories when recreating without a full project repository scan.
        let is_repo_or_inside = repository_roots
            .iter()
            .any(|repo| same_path(&src, repo, is_windows) || is_inside(&src, repo, is_windows));
        if is_repo_or_inside
            || (is_dir && fs::symlink_metadata(join_path(&src, ".git", is_windows)).is_ok())
        {
            continue;
        }

        // Plain wrapper directory containing discovered repositories stays a real directory.
        let contains_repo = repository_roots
            .iter()
            .any(|repo| is_inside(repo, &src, is_windows));
        if contains_repo {
            if depth < MAX_SHARE_DEPTH && is_dir {
                share_dir_entries(
                    &src,
                    &dst,
                    canonical_project_root,
                    repository_roots,
                    is_windows,
                    win_share_mode,
                    limits,
                    depth + 1,
                    out,
                );
            }
            continue;
        }

        // Never overwrite anything already placed in the container.
        if fs::symlink_metadata(&dst).is_ok() {
            continue;
        }

        if is_copied(&name, win_share_mode) {
            match share_lightweight_agent_dir(
                &src,
                &dst,
                is_link,
                is_dir,
                canonical_project_root,
                is_windows,
                win_share_mode,
                limits,
                &mut out.warnings,
            ) {
                Ok(AgentShareOutcome::Copied) => {
                    if let Some(digest) = agent_digest(Path::new(&dst)) {
                        out.agent_copies.push(AgentDirCopy {
                            path: dst.clone(),
                            source: src,
                            digest,
                        });
                    } else {
                        out.warnings.push(format!(
                            "Could not fingerprint copied agent directory {dst}"
                        ));
                    }
                    out.copied.push(dst);
                    continue;
                }
                Ok(AgentShareOutcome::Linked) => {
                    out.linked.push(dst);
                    continue;
                }
                Ok(AgentShareOutcome::Handled) => continue,
                Ok(AgentShareOutcome::NotDir) => {}
                Err(err) => {
                    out.warnings.push(format!(
                        "Could not share {src} into {dst}: {}",
                        os_error_code(&err)
                    ));
                    out.failed.push(src);
                    continue;
                }
            }
        }
        let res: io::Result<()> = if win_share_mode {
            if is_dir {
                create_directory_junction(&src, &dst).map(|()| {
                    out.linked.push(dst.clone());
                })
            } else if is_file {
                copy_file_excl(src_path, Path::new(&dst)).map(|()| {
                    out.copied.push(dst.clone());
                })
            } else {
                Ok(())
            }
        } else {
            create_posix_style_symlink(&src, &dst).map(|()| {
                out.linked.push(dst.clone());
            })
        };

        if let Err(err) = res {
            out.warnings.push(format!(
                "Could not share {src} into {dst}: {}",
                os_error_code(&err)
            ));
            out.failed.push(src);
        }
    }
}

enum AgentShareOutcome {
    Copied,
    Linked,
    Handled,
    NotDir,
}

#[allow(clippy::too_many_arguments)]
fn share_lightweight_agent_dir(
    src: &str,
    dst: &str,
    is_link: bool,
    is_dir: bool,
    canonical_project_root: &str,
    is_windows: bool,
    win_share_mode: bool,
    limits: ResolvedAgentDirCopyLimits,
    warnings: &mut Vec<String>,
) -> io::Result<AgentShareOutcome> {
    let root_real = if is_dir {
        canonicalize_path(src, is_windows).unwrap_or_else(|| resolve_path(src, "", is_windows))
    } else if is_link {
        let Some(resolved) = canonicalize_path(src, is_windows) else {
            warnings.push(format!(
                "Skipping broken agent config symlink {src} while assembling worktree."
            ));
            return Ok(AgentShareOutcome::Handled);
        };
        if !fs::metadata(&resolved).is_ok_and(|meta| meta.is_dir()) {
            return Ok(AgentShareOutcome::NotDir);
        }
        if same_path(&resolved, canonical_project_root, is_windows) {
            warnings.push(format!(
                "Skipping self-referential agent config symlink {src} -> {resolved}."
            ));
            return Ok(AgentShareOutcome::Handled);
        }
        if !inside_root(canonical_project_root, &resolved, is_windows) {
            warnings.push(format!(
                "Agent config symlink {src} resolves outside project root ({resolved}); falling back to directory junction at {dst}."
            ));
            create_directory_junction(src, dst)?;
            return Ok(AgentShareOutcome::Linked);
        }
        resolved
    } else {
        return Ok(AgentShareOutcome::NotDir);
    };

    let plan = plan_agent_dir_copy(&root_real, canonical_project_root, is_windows, limits);
    match plan {
        AgentDirCopyPlan::Exceeded { reason, detail } => {
            warnings.push(format!(
                "Materializing agent config directory {src} exceeded {reason} ({detail}); falling back to directory junction at {dst}."
            ));
            create_directory_junction(src, dst)?;
            Ok(AgentShareOutcome::Linked)
        }
        AgentDirCopyPlan::Ok {
            dirs,
            files,
            outside,
            skipped_symlinks,
        } => {
            warnings.extend(skipped_symlinks);
            let materialize = (|| -> io::Result<()> {
                fs::create_dir_all(dst)?;
                for rel_parts in &dirs {
                    let mut dir_path = dst.to_string();
                    for part in rel_parts {
                        dir_path = join_path(&dir_path, part, is_windows);
                    }
                    fs::create_dir_all(&dir_path)?;
                }
                for file in &files {
                    let mut target_file = dst.to_string();
                    for part in &file.rel_parts {
                        target_file = join_path(&target_file, part, is_windows);
                    }
                    if let Some(parent) = Path::new(&target_file).parent() {
                        fs::create_dir_all(parent)?;
                    }
                    copy_file_excl(Path::new(&file.src), Path::new(&target_file))?;
                }
                if !win_share_mode {
                    for link in outside {
                        let target = link.rel_parts.iter().fold(dst.to_owned(), |dir, part| {
                            join_path(&dir, part, is_windows)
                        });
                        create_posix_style_symlink(&link.src, &target)?;
                    }
                }
                Ok(())
            })();
            match materialize {
                Ok(()) => Ok(AgentShareOutcome::Copied),
                Err(err) => {
                    let _ = fs::remove_dir_all(dst);
                    warnings.push(format!(
                        "Could not materialize agent config directory {src} into {dst} ({}); falling back to directory junction.",
                        os_error_code(&err)
                    ));
                    create_directory_junction(src, dst)?;
                    Ok(AgentShareOutcome::Linked)
                }
            }
        }
    }
}

struct PlannedAgentFile {
    src: String,
    rel_parts: Vec<String>,
}

enum AgentDirCopyPlan {
    Ok {
        dirs: Vec<Vec<String>>,
        files: Vec<PlannedAgentFile>,
        outside: Vec<PlannedAgentFile>,
        skipped_symlinks: Vec<String>,
    },
    Exceeded {
        reason: &'static str,
        detail: String,
    },
}

struct AgentPlanState {
    dirs: Vec<Vec<String>>,
    files: Vec<PlannedAgentFile>,
    outside: Vec<PlannedAgentFile>,
    skipped_symlinks: Vec<String>,
    total_bytes: u64,
    total_files: usize,
    limits: ResolvedAgentDirCopyLimits,
}

fn has_dot_git_segment(root: &str, target: &str, is_windows: bool) -> bool {
    relative_segments_inside(root, target, is_windows)
        .is_some_and(|segs| segs.iter().any(|s| s.eq_ignore_ascii_case(".git")))
}

fn plan_agent_dir_copy(
    root_real: &str,
    canonical_project_root: &str,
    is_windows: bool,
    limits: ResolvedAgentDirCopyLimits,
) -> AgentDirCopyPlan {
    let mut state = AgentPlanState {
        dirs: Vec::new(),
        files: Vec::new(),
        outside: Vec::new(),
        skipped_symlinks: Vec::new(),
        total_bytes: 0,
        total_files: 0,
        limits,
    };
    let mut ancestors = HashSet::new();
    ancestors.insert(path_key(root_real, is_windows));

    if let Some((reason, detail)) = walk_agent_dir(
        root_real,
        &[],
        0,
        &ancestors,
        canonical_project_root,
        is_windows,
        &mut state,
    ) {
        return AgentDirCopyPlan::Exceeded { reason, detail };
    }

    AgentDirCopyPlan::Ok {
        dirs: state.dirs,
        files: state.files,
        outside: state.outside,
        skipped_symlinks: state.skipped_symlinks,
    }
}

fn walk_agent_dir(
    current_dir: &str,
    rel_parts: &[String],
    depth: usize,
    ancestors: &HashSet<String>,
    canonical_project_root: &str,
    is_windows: bool,
    state: &mut AgentPlanState,
) -> Option<(&'static str, String)> {
    let read = match fs::read_dir(current_dir) {
        Ok(iter) => iter,
        Err(err) => {
            state.skipped_symlinks.push(format!(
                "Could not read directory {current_dir} while materializing agent config: {}",
                os_error_code(&err)
            ));
            return None;
        }
    };

    let mut names = Vec::new();
    for entry in read.flatten() {
        if let Ok(name) = entry.file_name().into_string() {
            names.push(name);
        }
    }
    names.sort_by(|a, b| cmp_utf16(a, b));

    for name in names {
        if name.eq_ignore_ascii_case(".git") {
            continue;
        }
        let child_src = join_path(current_dir, &name, is_windows);
        let child_path = Path::new(&child_src);
        let Ok(lmeta) = fs::symlink_metadata(child_path) else {
            continue;
        };
        let mut child_rel = rel_parts.to_vec();
        child_rel.push(name);

        if is_symlink_or_junction(child_path, &lmeta) {
            let Some(resolved) = canonicalize_path(&child_src, is_windows) else {
                state.skipped_symlinks.push(format!(
                    "Skipped broken symlink {child_src} while materializing agent config directory."
                ));
                continue;
            };
            if !inside_root(canonical_project_root, &resolved, is_windows) {
                state.skipped_symlinks.push(format!(
                    "Did not copy symlink {child_src} -> {resolved} resolving outside project root {canonical_project_root}."
                ));
                state.outside.push(PlannedAgentFile {
                    src: resolved,
                    rel_parts: child_rel,
                });
                continue;
            }
            if has_dot_git_segment(canonical_project_root, &resolved, is_windows) {
                state.skipped_symlinks.push(format!(
                    "Skipped symlink {child_src} -> {resolved} pointing into git metadata."
                ));
                continue;
            }
            let resolved_key = path_key(&resolved, is_windows);
            if ancestors.contains(&resolved_key) {
                state.skipped_symlinks.push(format!(
                    "Skipped cyclic symlink {child_src} -> {resolved} while materializing agent config directory."
                ));
                continue;
            }
            let Ok(target_info) = fs::metadata(&resolved) else {
                state.skipped_symlinks.push(format!(
                    "Skipped unreadable symlink {child_src} while materializing agent config directory."
                ));
                continue;
            };
            if target_info.is_dir() {
                if folder_name(&resolved, is_windows).eq_ignore_ascii_case(".git") {
                    continue;
                }
                if depth >= state.limits.max_depth {
                    return Some((
                        "max_depth",
                        format!("depth > {} at {child_src}", state.limits.max_depth),
                    ));
                }
                state.dirs.push(child_rel.clone());
                let mut next_ancestors = ancestors.clone();
                next_ancestors.insert(resolved_key);
                if let Some(exceeded) = walk_agent_dir(
                    &resolved,
                    &child_rel,
                    depth + 1,
                    &next_ancestors,
                    canonical_project_root,
                    is_windows,
                    state,
                ) {
                    return Some(exceeded);
                }
            } else if target_info.is_file() {
                state.total_files += 1;
                if state.total_files > state.limits.max_files {
                    return Some((
                        "max_files",
                        format!(
                            "{} files > limit {}",
                            state.total_files, state.limits.max_files
                        ),
                    ));
                }
                state.total_bytes = state.total_bytes.saturating_add(target_info.len());
                if state.total_bytes > state.limits.max_bytes {
                    return Some((
                        "max_bytes",
                        format!(
                            "{} bytes > limit {}",
                            state.total_bytes, state.limits.max_bytes
                        ),
                    ));
                }
                state.files.push(PlannedAgentFile {
                    src: resolved,
                    rel_parts: child_rel,
                });
            }
            continue;
        }

        if lmeta.is_dir() {
            if depth >= state.limits.max_depth {
                return Some((
                    "max_depth",
                    format!("depth > {} at {child_src}", state.limits.max_depth),
                ));
            }
            let child_real =
                canonicalize_path(&child_src, is_windows).unwrap_or_else(|| child_src.clone());
            let child_key = path_key(&child_real, is_windows);
            if ancestors.contains(&child_key) {
                state.skipped_symlinks.push(format!(
                    "Skipped cyclic directory {child_src} -> {child_real} while materializing agent config directory."
                ));
                continue;
            }
            state.dirs.push(child_rel.clone());
            let mut next_ancestors = ancestors.clone();
            next_ancestors.insert(child_key);
            if let Some(exceeded) = walk_agent_dir(
                &child_real,
                &child_rel,
                depth + 1,
                &next_ancestors,
                canonical_project_root,
                is_windows,
                state,
            ) {
                return Some(exceeded);
            }
            continue;
        }

        if lmeta.is_file() {
            state.total_files += 1;
            if state.total_files > state.limits.max_files {
                return Some((
                    "max_files",
                    format!(
                        "{} files > limit {}",
                        state.total_files, state.limits.max_files
                    ),
                ));
            }
            state.total_bytes = state.total_bytes.saturating_add(lmeta.len());
            if state.total_bytes > state.limits.max_bytes {
                return Some((
                    "max_bytes",
                    format!(
                        "{} bytes > limit {}",
                        state.total_bytes, state.limits.max_bytes
                    ),
                ));
            }
            state.files.push(PlannedAgentFile {
                src: child_src,
                rel_parts: child_rel,
            });
        }
    }

    None
}

fn create_posix_style_symlink(src: &str, dst: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst)
    }
    #[cfg(windows)]
    {
        if fs::metadata(src).is_ok_and(|meta| meta.is_dir()) {
            // Try directory symlink first; fall back to NTFS junction when unprivileged.
            match std::os::windows::fs::symlink_dir(src, dst) {
                Ok(()) => Ok(()),
                Err(err) if matches!(err.raw_os_error(), Some(1314 | 5)) => {
                    create_directory_junction(src, dst)
                }
                Err(err) => Err(err),
            }
        } else {
            std::os::windows::fs::symlink_file(src, dst)
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (src, dst);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "symlinks unsupported",
        ))
    }
}

/// Creates an NTFS directory junction on Windows (works without Admin / Developer Mode) and a
/// regular symlink on POSIX (matching Node's `fs.symlink(src, dst, 'junction')`).
fn create_directory_junction(src: &str, dst: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst)
    }
    #[cfg(windows)]
    {
        create_windows_ntfs_junction(src, dst)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (src, dst);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "junctions unsupported",
        ))
    }
}

#[cfg(windows)]
fn create_windows_ntfs_junction(src: &str, dst: &str) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    let resolved_src = resolve_path(src, "", true);
    let clean_src = crate::host_paths::strip_windows_prefix(&resolved_src);
    let substitute = format!("\\??\\{clean_src}");
    let print_name = clean_src;

    let sub_u16: Vec<u16> = OsStr::new(&substitute).encode_wide().collect();
    let print_u16: Vec<u16> = OsStr::new(&print_name).encode_wide().collect();

    let sub_bytes = sub_u16
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    let print_bytes = print_u16
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    let path_buf_bytes = sub_bytes + 2 + print_bytes + 2;
    let reparse_data_len = 8 + path_buf_bytes;
    let total_len = 8 + reparse_data_len;
    if reparse_data_len > u16::MAX as usize || total_len > 16 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target too long",
        ));
    }

    let mut buffer = Vec::with_capacity(total_len);
    buffer.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend_from_slice(&(reparse_data_len as u16).to_le_bytes());
    buffer.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buffer.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buffer.extend_from_slice(&(sub_bytes as u16).to_le_bytes()); // SubstituteNameLength
    buffer.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes()); // PrintNameOffset
    buffer.extend_from_slice(&(print_bytes as u16).to_le_bytes()); // PrintNameLength
    for code_unit in &sub_u16 {
        buffer.extend_from_slice(&code_unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());
    for code_unit in &print_u16 {
        buffer.extend_from_slice(&code_unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());

    fs::create_dir(dst)?;

    let mut dst_wide: Vec<u16> = OsStr::new(dst).encode_wide().collect();
    dst_wide.push(0);

    let handle = unsafe {
        CreateFileW(
            dst_wide.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        let _ = fs::remove_dir(dst);
        return Err(err);
    }

    let mut bytes_returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            null_mut(),
            0,
            &mut bytes_returned,
            null_mut(),
        )
    };
    let last_err = if ok == 0 {
        Some(io::Error::last_os_error())
    } else {
        None
    };
    unsafe {
        CloseHandle(handle);
    }
    if let Some(err) = last_err {
        let _ = fs::remove_dir(dst);
        return Err(err);
    }
    Ok(())
}

fn same_file_content(file_a: &Path, file_b: &Path) -> bool {
    let Ok(info_a) = fs::symlink_metadata(file_a) else {
        return false;
    };
    let Ok(info_b) = fs::metadata(file_b) else {
        return false;
    };
    if is_symlink_or_junction(file_a, &info_a)
        || !info_a.is_file()
        || !info_b.is_file()
        || info_a.len() != info_b.len()
    {
        return false;
    }
    if info_a.len() == 0 {
        return true;
    }
    let (Ok(mut fh_a), Ok(mut fh_b)) = (File::open(file_a), File::open(file_b)) else {
        return false;
    };
    let buf_len = (info_a.len() as usize).min(COMPARE_CHUNK_BYTES);
    let mut buf_a = vec![0u8; buf_len];
    let mut buf_b = vec![0u8; buf_len];
    let mut remaining = info_a.len();
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf_len);
        if fh_a.read_exact(&mut buf_a[..to_read]).is_err() {
            return false;
        }
        if fh_b.read_exact(&mut buf_b[..to_read]).is_err() {
            return false;
        }
        if buf_a[..to_read] != buf_b[..to_read] {
            return false;
        }
        remaining -= to_read as u64;
    }
    true
}

fn is_unmodified_shared_copy(
    win_share_mode: bool,
    file_path: &str,
    shared_root: &SharedRootInput,
    repository_paths: &[String],
    is_windows: bool,
) -> bool {
    let target_dir = resolve_path(&shared_root.target_dir, "", is_windows);
    let Some(parts) = relative_segments_inside(&target_dir, file_path, is_windows) else {
        return false;
    };
    let mut eligible = false;
    let mut cur = target_dir;
    for (depth, seg) in parts.iter().enumerate() {
        if (win_share_mode && depth + 1 == parts.len()) || is_copied(seg, win_share_mode) {
            eligible = true;
            break;
        }
        let next = join_path(&cur, seg, is_windows);
        let is_wrapper = depth < MAX_SHARE_DEPTH
            && repository_paths
                .iter()
                .any(|repo_path| is_inside(repo_path, &next, is_windows));
        if !is_wrapper {
            break;
        }
        cur = next;
    }
    if !eligible {
        return false;
    }
    let mut source_file = resolve_path(&shared_root.source_dir, "", is_windows);
    for seg in &parts {
        source_file = join_path(&source_file, seg, is_windows);
    }
    same_file_content(Path::new(file_path), Path::new(&source_file))
}

pub(crate) fn count_container_extra_files(
    req: &CountExtraFilesInput,
    is_windows: bool,
) -> Result<usize, String> {
    let win_share_mode = parse_share_mode(req.share_mode.as_deref(), is_windows)?;
    let container_root = resolve_path(&req.container_root, "", is_windows);
    let resolved_repos: Vec<String> = req
        .repository_paths
        .iter()
        .map(|repo| resolve_path(repo, "", is_windows))
        .collect();
    if resolved_repos
        .iter()
        .any(|repo| same_path(repo, &container_root, is_windows))
    {
        return Ok(0);
    }
    let repo_keys: HashSet<String> = resolved_repos
        .iter()
        .map(|repo| path_key(repo, is_windows))
        .collect();

    let mut count = 0usize;
    let copies: std::collections::HashMap<_, _> = req
        .agent_copies
        .iter()
        .map(|copy| (path_key(&copy.path, is_windows), copy))
        .collect();
    let mut stack = vec![(container_root, None::<&AgentDirCopy>)];

    while let Some((dir, in_copy)) = stack.pop() {
        if count >= MAX_CONTAINER_EXTRA_FILES {
            break;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if count >= MAX_CONTAINER_EXTRA_FILES {
                break;
            }
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let target = join_path(&dir, &name, is_windows);
            if repo_keys.contains(&path_key(&target, is_windows)) {
                continue;
            }
            let target_path = Path::new(&target);
            let Ok(info) = fs::symlink_metadata(target_path) else {
                continue;
            };
            if is_symlink_or_junction(target_path, &info) {
                continue;
            }
            if info.is_dir() {
                let copy = in_copy.or_else(|| copies.get(&path_key(&target, is_windows)).copied());
                if in_copy.is_none()
                    && let Some(copy) = copy
                    && agent_digest(target_path).as_deref() == Some(&copy.digest)
                {
                    continue;
                }
                stack.push((target, copy));
                continue;
            }
            if !info.is_file() {
                continue;
            }
            if let Some(copy) = in_copy
                && let Some(parts) = relative_segments_inside(&copy.path, &target, is_windows)
                && same_file_content(
                    target_path,
                    &Path::new(&copy.source).join(parts.iter().collect::<std::path::PathBuf>()),
                )
            {
                continue;
            }
            if let Some(shared) = req.shared_root.as_ref()
                && is_unmodified_shared_copy(
                    win_share_mode,
                    &target,
                    shared,
                    &resolved_repos,
                    is_windows,
                )
            {
                continue;
            }
            count += 1;
        }
    }

    Ok(count)
}

fn remove_container(target: &Path) -> io::Result<()> {
    use std::path::{Component, PathBuf};
    // Normalize trailing separators before lstat: on Unix a trailing slash dereferences
    // a directory symlink. Refuse relative paths, roots and parent references.
    let target: PathBuf = target.components().collect();
    if !target.is_absolute()
        || target.parent().is_none()
        || target
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let meta = fs::symlink_metadata(&target)?;
    if is_symlink_or_junction(&target, &meta) {
        unlink_link_entry(&target, &meta)
    } else if meta.is_dir() {
        // remove_dir_all unlinks nested symlinks without following them. A separate
        // read_dir pass could descend through a root swapped for a junction.
        fs::remove_dir_all(&target)
    } else {
        fs::remove_file(&target)
    }
}

pub(crate) fn remove_container_safely(
    req: &RemoveContainerSafelyInput,
) -> RemoveContainerSafelyOutput {
    match remove_container(Path::new(&req.container_root)) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            let code = match err.kind() {
                io::ErrorKind::DirectoryNotEmpty => "ENOTEMPTY",
                io::ErrorKind::ResourceBusy => "EBUSY",
                io::ErrorKind::InvalidInput => "EINVAL",
                #[cfg(windows)]
                _ if matches!(err.raw_os_error(), Some(32 | 33 | 170)) => "EBUSY",
                _ => os_error_code(&err),
            };
            RemoveContainerSafelyOutput {
                ok: false,
                error_code: Some(code.to_string()),
                error_message: Some(format!("Could not remove worktree container ({code})")),
            }
        }
        _ => RemoveContainerSafelyOutput {
            ok: true,
            error_code: None,
            error_message: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-wt-taskfolder-{}-{}-{id}",
                std::process::id(),
                label
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            let canon = fs::canonicalize(&dir).unwrap_or(dir);
            let path = if cfg!(windows) {
                PathBuf::from(crate::host_paths::strip_windows_prefix(
                    &canon.to_string_lossy(),
                ))
            } else {
                canon
            };
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn shares_windows_agent_dirs_within_limits_and_counts_extra_files() {
        let tmp = TempDir::new("share");
        let ws = tmp.0.join("ws");
        let repo_a = ws.join("repo-a");
        let container = tmp.0.join("container");
        let container_repo_a = container.join("repo-a");
        fs::create_dir_all(ws.join(".agents").join("skills")).unwrap();
        fs::create_dir_all(ws.join("docs")).unwrap();
        fs::create_dir_all(repo_a.join(".git")).unwrap();
        fs::create_dir_all(&container_repo_a).unwrap();
        fs::write(ws.join("README.md"), "shared readme\n").unwrap();
        fs::write(
            ws.join(".agents").join("skills").join("SKILL.md"),
            "# skill\n",
        )
        .unwrap();
        fs::write(ws.join("docs").join("guide.md"), "# guide\n").unwrap();
        fs::write(container_repo_a.join("inside-repo.txt"), "repo\n").unwrap();

        let is_win = cfg!(windows);
        let shared = share_plain_entries(
            &SharePlainEntriesInput {
                source_dir: ws.to_string_lossy().into_owned(),
                target_dir: container.to_string_lossy().into_owned(),
                repository_roots: vec![repo_a.to_string_lossy().into_owned()],
                platform: if is_win { "win32" } else { "linux" }.to_string(),
                share_mode: Some("win32".to_string()),
                agent_dir_copy_limits: None,
            },
            is_win,
        )
        .unwrap();

        let agents_dst = container.join(".agents");
        let agents_meta = fs::symlink_metadata(&agents_dst).unwrap();
        assert!(!is_symlink_or_junction(&agents_dst, &agents_meta));
        assert!(agents_meta.is_dir());
        assert!(shared.copied.iter().any(|p| p.ends_with(".agents")));

        let docs_dst = container.join("docs");
        let docs_meta = fs::symlink_metadata(&docs_dst).unwrap();
        assert!(is_symlink_or_junction(&docs_dst, &docs_meta));
        assert!(shared.linked.iter().any(|p| p.ends_with("docs")));

        // Clean container with unmodified Windows shared copies counts 0 extra files.
        let count_clean = count_container_extra_files(
            &CountExtraFilesInput {
                container_root: container.to_string_lossy().into_owned(),
                repository_paths: vec![container_repo_a.to_string_lossy().into_owned()],
                platform: if is_win { "win32" } else { "linux" }.to_string(),
                agent_copies: shared.agent_copies.clone(),
                shared_root: Some(SharedRootInput {
                    source_dir: ws.to_string_lossy().into_owned(),
                    target_dir: container.to_string_lossy().into_owned(),
                }),
                share_mode: Some("win32".to_string()),
            },
            is_win,
        )
        .unwrap();
        assert_eq!(count_clean, 0);

        // Adding a unique file and editing a copied shared file are both counted.
        fs::write(container.join("notes.md"), "unique\n").unwrap();
        fs::write(container.join("README.md"), "modified\n").unwrap();
        let count_dirty = count_container_extra_files(
            &CountExtraFilesInput {
                container_root: container.to_string_lossy().into_owned(),
                repository_paths: vec![container_repo_a.to_string_lossy().into_owned()],
                platform: if is_win { "win32" } else { "linux" }.to_string(),
                agent_copies: shared.agent_copies.clone(),
                shared_root: Some(SharedRootInput {
                    source_dir: ws.to_string_lossy().into_owned(),
                    target_dir: container.to_string_lossy().into_owned(),
                }),
                share_mode: Some("win32".to_string()),
            },
            is_win,
        )
        .unwrap();
        assert_eq!(count_dirty, 2);

        // Removing the container preserves source `docs/guide.md` and `.agents/skills/SKILL.md`.
        let removed = remove_container_safely(&RemoveContainerSafelyInput {
            container_root: container.to_string_lossy().into_owned(),
            platform: if is_win { "win32" } else { "linux" }.to_string(),
        });
        assert!(removed.ok);
        assert!(!container.exists());
        assert_eq!(
            fs::read_to_string(ws.join("docs").join("guide.md")).unwrap(),
            "# guide\n"
        );
        assert_eq!(
            fs::read_to_string(ws.join(".agents").join("skills").join("SKILL.md")).unwrap(),
            "# skill\n"
        );
    }

    #[test]
    fn falls_back_to_junction_when_agent_dir_exceeds_limits() {
        let tmp = TempDir::new("limits");
        let ws = tmp.0.join("ws");
        let dst = tmp.0.join("dst");
        fs::create_dir_all(ws.join(".agents").join("skills")).unwrap();
        fs::write(
            ws.join(".agents").join("skills").join("big.bin"),
            vec![b'x'; 256],
        )
        .unwrap();

        let is_win = cfg!(windows);
        let res = share_plain_entries(
            &SharePlainEntriesInput {
                source_dir: ws.to_string_lossy().into_owned(),
                target_dir: dst.to_string_lossy().into_owned(),
                repository_roots: Vec::new(),
                platform: if is_win { "win32" } else { "linux" }.to_string(),
                share_mode: Some("win32".to_string()),
                agent_dir_copy_limits: Some(AgentDirCopyLimitsInput {
                    max_bytes: Some(128),
                    max_files: None,
                    max_depth: None,
                }),
            },
            is_win,
        )
        .unwrap();
        let agents_dst = dst.join(".agents");
        let meta = fs::symlink_metadata(&agents_dst).unwrap();
        assert!(is_symlink_or_junction(&agents_dst, &meta));
        assert!(res.warnings.iter().any(|w| w.contains("max_bytes")));
    }
}
