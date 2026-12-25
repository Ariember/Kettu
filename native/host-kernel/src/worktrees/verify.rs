//! Worktree `.git` pointer verification, integrity checks, ownership/safety checks,
//! Git porcelain list/status parsing, and root/target directory preparation.

use crate::host_paths::{
    canonicalize_path, dirname_for_platform, is_inside, join_path, resolve_git_path, resolve_path,
};
use crate::js_text::{is_js_whitespace, trim_js};
use crate::process_status::os_error_code;
use crate::worktrees::{
    folder_name, is_symlink_or_junction, same_path, unlink_link_entry, validate_platform,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

const MAX_DOT_GIT_FILE_BYTES: usize = 64 * 1024;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifyDotGitInput {
    worktree_path: String,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum VerifyDotGitOutput {
    Ok {
        ok: bool,
        #[serde(rename = "gitDir")]
        git_dir: String,
    },
    Err {
        ok: bool,
        reason: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadDotGitPointerInput {
    dir: String,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ReadDotGitPointerOutput {
    pointer: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IsIntactInput {
    path: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    repositories: Vec<String>,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct IsIntactOutput {
    intact: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IsSafeLeftoverDirInput {
    pub(crate) canonical_repo: String,
    pub(crate) canonical_repo_root: String,
    pub(crate) target_path: String,
    pub(crate) home_dir: String,
    #[serde(default)]
    pub(crate) container_root: Option<String>,
    pub(crate) platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct IsSafeLeftoverDirOutput {
    safe: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParseWorktreeListInput {
    output: String,
    platform: String,
    #[serde(default)]
    canonicalize: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListedWorktree {
    pub(crate) path: String,
    pub(crate) head: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) bare: bool,
    pub(crate) detached: bool,
    pub(crate) prunable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CountStatusEntriesInput {
    output: String,
    #[serde(default)]
    managed_child_paths: Vec<String>,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CountStatusEntriesOutput {
    count: usize,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProbeExplicitRepoInput {
    pub(crate) resolved: String,
    pub(crate) canonical_owner_root: String,
    pub(crate) raw_top_level: String,
    pub(crate) raw_git_dir: String,
    pub(crate) raw_common_dir: String,
    #[serde(default)]
    pub(crate) enclosing_module_roots: Vec<String>,
    pub(crate) platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProbeExplicitRepoOutput {
    valid: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareAddTargetInput {
    target_path: String,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrepareAddTargetOutput {
    pub(crate) status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EnsureRootInput {
    #[serde(default)]
    pub(crate) root: Option<String>,
    #[serde(default)]
    pub(crate) beside: Option<String>,
    #[serde(default)]
    pub(crate) fallback: Option<String>,
    pub(crate) platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EnsureRootOutput {
    pub(crate) ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PathStateInput {
    path: String,
    platform: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PathStateOutput {
    pub(crate) exists: bool,
    pub(crate) is_directory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error_message: Option<String>,
}

pub fn run(method: &str, input: Value) -> Result<Value, String> {
    match method {
        "worktrees.verifyDotGit" => {
            let req: VerifyDotGitInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = verify_dot_git(&req.worktree_path, is_windows);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.readDotGitPointer" => {
            let req: ReadDotGitPointerInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = ReadDotGitPointerOutput {
                pointer: read_dot_git_pointer(&req.dir, is_windows),
            };
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.isIntact" => {
            let req: IsIntactInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = IsIntactOutput {
                intact: is_intact(&req, is_windows),
            };
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.isSafeLeftoverDir" => {
            let req: IsSafeLeftoverDirInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = IsSafeLeftoverDirOutput {
                safe: is_safe_leftover_dir(&req, is_windows),
            };
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.parseWorktreeList" => {
            let req: ParseWorktreeListInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = parse_worktree_list(&req.output, is_windows, req.canonicalize);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.countStatusEntries" => {
            let req: CountStatusEntriesInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = CountStatusEntriesOutput {
                count: count_status_entries(&req.output, &req.managed_child_paths, is_windows),
            };
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.probeExplicitRepo" => {
            let req: ProbeExplicitRepoInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = ProbeExplicitRepoOutput {
                valid: probe_explicit_repo(&req, is_windows),
            };
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.prepareAddTarget" => {
            let req: PrepareAddTargetInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = prepare_add_target(&req.target_path, is_windows);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.ensureRoot" => {
            let req: EnsureRootInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let is_windows = validate_platform(&req.platform)?;
            let out = ensure_root(&req, is_windows);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        "worktrees.pathState" => {
            let req: PathStateInput = serde_json::from_value(input)
                .map_err(|err| format!("invalid {method} input: {err}"))?;
            let _is_windows = validate_platform(&req.platform)?;
            let out = path_state(&req.path);
            serde_json::to_value(out).map_err(|err| format!("failed to encode {method}: {err}"))
        }
        _ => Err(format!("unsupported worktrees verify operation: {method}")),
    }
}

fn parse_dot_git_pointer(content: &str) -> Option<String> {
    let stripped = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let first_line = stripped.split('\n').next().unwrap_or_default();
    let first_line = first_line.strip_suffix('\r').unwrap_or(first_line);
    let trimmed = trim_js(first_line);
    let prefix = trimmed.get(..7)?;
    if !prefix.eq_ignore_ascii_case("gitdir:") {
        return None;
    }
    let target = trim_js(&trimmed[7..]);
    if target.is_empty() {
        None
    } else {
        Some(target.to_owned())
    }
}

/// Reads a bounded regular `.git` file (rejecting symlinks, directories, FIFOs, and huge files).
fn read_regular_dot_git_text(dot_git: &Path) -> Result<String, &'static str> {
    let lmeta = fs::symlink_metadata(dot_git).map_err(|_| "missing")?;
    if is_symlink_or_junction(dot_git, &lmeta) || !lmeta.is_file() {
        return Err("not_file");
    }
    if lmeta.len() > MAX_DOT_GIT_FILE_BYTES as u64 {
        return Err("unreadable");
    }
    let file = fs::File::open(dot_git).map_err(|_| "unreadable")?;
    let hmeta = file.metadata().map_err(|_| "unreadable")?;
    if !hmeta.is_file() || hmeta.len() > MAX_DOT_GIT_FILE_BYTES as u64 {
        return Err("unreadable");
    }
    let mut bytes = Vec::with_capacity((hmeta.len() as usize).min(4096));
    file.take(MAX_DOT_GIT_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "unreadable")?;
    if bytes.len() > MAX_DOT_GIT_FILE_BYTES {
        return Err("unreadable");
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub(crate) fn verify_dot_git(worktree_path: &str, is_windows: bool) -> VerifyDotGitOutput {
    let dot_git_str = join_path(worktree_path, ".git", is_windows);
    let dot_git = Path::new(&dot_git_str);
    let content = match read_regular_dot_git_text(dot_git) {
        Ok(text) => text,
        Err("missing") => {
            return VerifyDotGitOutput::Err {
                ok: false,
                reason: format!("Worktree at {worktree_path} is missing .git metadata."),
            };
        }
        Err("not_file") => {
            return VerifyDotGitOutput::Err {
                ok: false,
                reason: format!(
                    "Worktree at {worktree_path} does not contain a linked .git pointer file."
                ),
            };
        }
        Err(_) => {
            return VerifyDotGitOutput::Err {
                ok: false,
                reason: format!("Could not read .git metadata at {worktree_path}."),
            };
        }
    };
    let Some(pointer) = parse_dot_git_pointer(&content) else {
        return VerifyDotGitOutput::Err {
            ok: false,
            reason: format!("Worktree .git file at {worktree_path} has no gitdir pointer."),
        };
    };
    let git_dir = resolve_git_path(worktree_path, &pointer, is_windows);
    match fs::metadata(&git_dir) {
        Ok(meta) if meta.is_dir() => VerifyDotGitOutput::Ok { ok: true, git_dir },
        Ok(_) => VerifyDotGitOutput::Err {
            ok: false,
            reason: format!(
                "Worktree gitdir {git_dir} referenced by {worktree_path} is not a directory."
            ),
        },
        Err(_) => VerifyDotGitOutput::Err {
            ok: false,
            reason: format!(
                "Worktree gitdir {git_dir} referenced by {worktree_path} does not exist."
            ),
        },
    }
}

pub(crate) fn read_dot_git_pointer(dir: &str, is_windows: bool) -> Option<String> {
    let dot_git_str = join_path(dir, ".git", is_windows);
    let content = read_regular_dot_git_text(Path::new(&dot_git_str)).ok()?;
    parse_dot_git_pointer(&content)
}

/// Verifies that `worktree_path`, `worktree_path/.git`, `git_dir`, and `git_dir/gitdir`
/// are real non-symlink filesystem entries whose pointers reference each other directly.
pub(crate) fn verify_mutual_worktree_links(
    worktree_path: &str,
    git_dir: &str,
    common_dir: &str,
    is_windows: bool,
) -> Result<(), String> {
    let wt_path = Path::new(worktree_path);
    let Ok(wt_info) = fs::symlink_metadata(wt_path) else {
        return Err("The linked worktree directory does not exist.".to_owned());
    };
    if !wt_info.is_dir() || is_symlink_or_junction(wt_path, &wt_info) {
        return Err("The linked worktree path must be a real directory.".to_owned());
    }

    let dot_git = join_path(worktree_path, ".git", is_windows);
    let dot_git_path = Path::new(&dot_git);
    let Ok(dot_git_info) = fs::symlink_metadata(dot_git_path) else {
        return Err("The linked worktree is missing its .git pointer file.".to_owned());
    };
    if !dot_git_info.is_file() || is_symlink_or_junction(dot_git_path, &dot_git_info) {
        return Err("The linked worktree .git entry must be a regular file.".to_owned());
    }

    let forward_raw = read_regular_dot_git_text(dot_git_path).unwrap_or_default();
    let Some(forward_pointer) = parse_dot_git_pointer(&forward_raw) else {
        return Err("The linked worktree .git file has no valid gitdir pointer.".to_owned());
    };
    let forward_resolved = resolve_git_path(worktree_path, &forward_pointer, is_windows);
    let forward_path = Path::new(&forward_resolved);
    let Ok(forward_dir_info) = fs::symlink_metadata(forward_path) else {
        return Err("The linked worktree gitdir target does not exist.".to_owned());
    };
    if !forward_dir_info.is_dir() || is_symlink_or_junction(forward_path, &forward_dir_info) {
        return Err("The linked worktree gitdir target must be a real directory.".to_owned());
    }
    let Some(forward_canonical) = canonicalize_path(&forward_resolved, is_windows) else {
        return Err("The linked worktree .git pointer does not match its gitdir.".to_owned());
    };
    if !same_path(&forward_canonical, git_dir, is_windows) {
        return Err("The linked worktree .git pointer does not match its gitdir.".to_owned());
    }
    let worktrees_dir = join_path(common_dir, "worktrees", is_windows);
    if !same_path(
        &dirname_for_platform(git_dir, is_windows),
        &worktrees_dir,
        is_windows,
    ) {
        return Err(
            "The linked worktree gitdir is not registered under the repository worktrees folder."
                .to_owned(),
        );
    }

    let back_file = join_path(git_dir, "gitdir", is_windows);
    let back_file_path = Path::new(&back_file);
    let Ok(back_file_info) = fs::symlink_metadata(back_file_path) else {
        return Err("The repository worktree metadata is missing its gitdir file.".to_owned());
    };
    if !back_file_info.is_file() || is_symlink_or_junction(back_file_path, &back_file_info) {
        return Err("The repository worktree gitdir entry must be a regular file.".to_owned());
    }
    let back_text = read_regular_dot_git_text(back_file_path).unwrap_or_default();
    let back_first_line = back_text
        .trim_start_matches('\u{feff}')
        .split(['\r', '\n'])
        .next()
        .map(trim_js)
        .unwrap_or("");
    if back_first_line.is_empty() {
        return Err("The repository worktree gitdir file is empty.".to_owned());
    }
    let back_resolved = resolve_git_path(git_dir, back_first_line, is_windows);
    let back_target_path = Path::new(&back_resolved);
    let Ok(back_target_info) = fs::symlink_metadata(back_target_path) else {
        return Err("The repository worktree gitdir target does not exist.".to_owned());
    };
    if !back_target_info.is_file() || is_symlink_or_junction(back_target_path, &back_target_info) {
        return Err(
            "The repository worktree gitdir target must be a regular .git file.".to_owned(),
        );
    }
    let back_canonical = canonicalize_path(&back_resolved, is_windows);
    let dot_git_canonical = canonicalize_path(&dot_git, is_windows);
    match (back_canonical, dot_git_canonical) {
        (Some(back_c), Some(dot_c)) if same_path(&back_c, &dot_c, is_windows) => Ok(()),
        _ => {
            Err("The repository worktree metadata does not point back to this worktree.".to_owned())
        }
    }
}

pub(crate) fn is_directory(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn is_intact(req: &IsIntactInput, is_windows: bool) -> bool {
    if !is_directory(&req.path) {
        return false;
    }
    if let Some(cwd) = req.cwd.as_deref()
        && !is_directory(cwd)
    {
        return false;
    }
    if !req.repositories.is_empty() {
        for repo_path in &req.repositories {
            if !is_directory(repo_path) {
                return false;
            }
            if !matches!(
                verify_dot_git(repo_path, is_windows),
                VerifyDotGitOutput::Ok { .. }
            ) {
                return false;
            }
        }
        return true;
    }
    matches!(
        verify_dot_git(&req.path, is_windows),
        VerifyDotGitOutput::Ok { .. }
    )
}

pub(crate) fn is_safe_leftover_dir(req: &IsSafeLeftoverDirInput, is_windows: bool) -> bool {
    let target = Path::new(&req.target_path);
    let Ok(info) = fs::symlink_metadata(target) else {
        return false;
    };
    if !info.is_dir() || is_symlink_or_junction(target, &info) {
        return false;
    }
    let canonical_target = canonicalize_path(&req.target_path, is_windows)
        .unwrap_or_else(|| resolve_path(&req.target_path, "", is_windows));
    if same_path(&canonical_target, &req.canonical_repo, is_windows)
        || is_inside(&req.canonical_repo, &canonical_target, is_windows)
        || same_path(&canonical_target, &req.canonical_repo_root, is_windows)
        || is_inside(&req.canonical_repo_root, &canonical_target, is_windows)
    {
        return false;
    }

    if let Some(container_root) = req.container_root.as_deref() {
        let canonical_container = canonicalize_path(container_root, is_windows)
            .unwrap_or_else(|| container_root.to_string());
        if is_inside(&canonical_target, &canonical_container, is_windows) {
            return true;
        }
    }

    let repo_name = folder_name(&req.canonical_repo_root, is_windows);
    let parent = dirname_for_platform(&req.canonical_repo_root, is_windows);
    let beside_root = join_path(&parent, &format!("{repo_name}-worktrees"), is_windows);
    let canonical_home =
        canonicalize_path(&req.home_dir, is_windows).unwrap_or_else(|| req.home_dir.clone());
    let home_root = join_path(
        &join_path(&canonical_home, ".kettu", is_windows),
        "worktrees",
        is_windows,
    );
    if is_inside(&canonical_target, &beside_root, is_windows)
        || is_inside(&canonical_target, &home_root, is_windows)
    {
        return true;
    }

    let dot_git_str = join_path(&canonical_target, ".git", is_windows);
    if let Ok(content) = read_regular_dot_git_text(Path::new(&dot_git_str))
        && content
            .trim_start_matches(is_js_whitespace)
            .starts_with("gitdir:")
    {
        return true;
    }

    false
}

pub(crate) fn is_commit_oid(value: &str) -> bool {
    let len = value.len();
    (len == 40 || len == 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(crate) fn parse_worktree_list(
    output: &str,
    is_windows: bool,
    canonicalize: bool,
) -> Vec<ListedWorktree> {
    let mut listed: Vec<ListedWorktree> = Vec::new();
    for field in output.split('\0') {
        if let Some(wt_path) = field.strip_prefix("worktree ") {
            listed.push(ListedWorktree {
                path: wt_path.to_owned(),
                head: None,
                branch: None,
                bare: false,
                detached: false,
                prunable: false,
            });
        } else if let Some(current) = listed.last_mut() {
            if let Some(oid_raw) = field.strip_prefix("HEAD ") {
                let oid = trim_js(oid_raw);
                current.head =
                    (is_commit_oid(oid) && !oid.bytes().all(|b| b == b'0')).then(|| oid.to_owned());
            } else if let Some(branch) = field.strip_prefix("branch refs/heads/") {
                current.branch = Some(branch.to_owned());
            } else if field == "bare" {
                current.bare = true;
            } else if field == "detached" {
                current.detached = true;
            } else if field == "prunable" || field.starts_with("prunable ") {
                current.prunable = true;
            }
        }
    }

    if canonicalize {
        for entry in &mut listed {
            if let Some(canon) = canonicalize_path(&entry.path, is_windows) {
                entry.path = canon;
            }
        }
    }

    listed
}

pub(crate) fn count_status_entries(
    output: &str,
    managed_child_paths: &[String],
    is_windows: bool,
) -> usize {
    let managed: HashSet<String> = managed_child_paths
        .iter()
        .map(|value| {
            let normalized = value.replace('\\', "/");
            let trimmed = normalized.trim_end_matches('/');
            if is_windows {
                trimmed.to_lowercase()
            } else {
                trimmed.to_owned()
            }
        })
        .filter(|value| !value.is_empty())
        .collect();

    let fields: Vec<&str> = output.split('\0').collect();
    let mut count = 0usize;
    let mut i = 0usize;
    while i < fields.len() {
        let field = fields[i];
        i += 1;
        if field.is_empty() {
            continue;
        }
        let bytes = field.as_bytes();
        let is_rename_or_copy = bytes[0] == b'R' || bytes[0] == b'C';
        if !managed.is_empty() && bytes.len() > 3 && bytes[0] == b' ' && bytes[1] == b'M' {
            let rel = field[3..].replace('\\', "/");
            let trimmed = rel.trim_end_matches('/');
            let key = if is_windows {
                trimmed.to_lowercase()
            } else {
                trimmed.to_owned()
            };
            if managed.contains(&key) {
                continue;
            }
        }
        count += 1;
        if is_rename_or_copy {
            i += 1;
        }
    }
    count
}

fn dot_git_kind(folder: &str, is_windows: bool) -> Option<&'static str> {
    let dot_git = join_path(folder, ".git", is_windows);
    let meta = fs::metadata(&dot_git).ok()?;
    if meta.is_dir() {
        Some("directory")
    } else if meta.is_file() {
        Some("file")
    } else {
        None
    }
}

pub(crate) fn probe_explicit_repo(req: &ProbeExplicitRepoInput, is_windows: bool) -> bool {
    if !is_directory(&req.resolved) {
        return false;
    }
    let Some(entry_kind) = dot_git_kind(&req.resolved, is_windows) else {
        return false;
    };
    let Some(canonical_top) = canonicalize_path(
        &resolve_git_path(&req.resolved, &req.raw_top_level, is_windows),
        is_windows,
    ) else {
        return false;
    };
    let Some(canonical_git_dir) = canonicalize_path(
        &resolve_git_path(&req.resolved, &req.raw_git_dir, is_windows),
        is_windows,
    ) else {
        return false;
    };
    let Some(canonical_common_dir) = canonicalize_path(
        &resolve_git_path(&req.resolved, &req.raw_common_dir, is_windows),
        is_windows,
    ) else {
        return false;
    };

    if !same_path(&canonical_top, &req.resolved, is_windows) {
        return false;
    }
    if !same_path(&canonical_git_dir, &canonical_common_dir, is_windows) {
        return false;
    }
    if is_inside(&canonical_git_dir, &req.canonical_owner_root, is_windows) {
        return true;
    }
    if entry_kind == "file"
        && req
            .enclosing_module_roots
            .iter()
            .any(|root| is_inside(&canonical_git_dir, root, is_windows))
    {
        return true;
    }
    false
}

pub(crate) fn prepare_add_target(target_path: &str, is_windows: bool) -> PrepareAddTargetOutput {
    let target = Path::new(target_path);
    let status = match fs::symlink_metadata(target) {
        Ok(meta) => {
            if is_symlink_or_junction(target, &meta) {
                if let Err(err) = unlink_link_entry(target, &meta) {
                    return PrepareAddTargetOutput {
                        status: "error",
                        error_code: Some(os_error_code(&err).to_string()),
                        error_message: Some(format!(
                            "Could not remove existing link ({})",
                            os_error_code(&err)
                        )),
                    };
                }
                "unlinked_symlink"
            } else if meta.is_dir() {
                match fs::read_dir(target) {
                    Ok(mut entries) => {
                        if entries.next().is_some() {
                            return PrepareAddTargetOutput {
                                status: "conflict",
                                error_code: None,
                                error_message: None,
                            };
                        }
                        "empty_dir"
                    }
                    Err(err) => {
                        return PrepareAddTargetOutput {
                            status: "error",
                            error_code: Some(os_error_code(&err).to_string()),
                            error_message: Some(format!(
                                "Could not inspect target directory ({})",
                                os_error_code(&err)
                            )),
                        };
                    }
                }
            } else {
                return PrepareAddTargetOutput {
                    status: "conflict",
                    error_code: None,
                    error_message: None,
                };
            }
        }
        Err(err) if matches!(os_error_code(&err), "ENOENT" | "ENOTDIR") => "missing",
        Err(err) => {
            return PrepareAddTargetOutput {
                status: "error",
                error_code: Some(os_error_code(&err).to_string()),
                error_message: Some(format!(
                    "Could not inspect target path ({})",
                    os_error_code(&err)
                )),
            };
        }
    };

    let parent = dirname_for_platform(target_path, is_windows);
    if !parent.is_empty()
        && let Err(err) = fs::create_dir_all(&parent)
    {
        return PrepareAddTargetOutput {
            status: "error",
            error_code: Some(os_error_code(&err).to_string()),
            error_message: Some(format!(
                "Could not create parent directory ({})",
                os_error_code(&err)
            )),
        };
    }

    PrepareAddTargetOutput {
        status,
        error_code: None,
        error_message: None,
    }
}

fn check_dir_writable(dir: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(Path::new(dir).as_os_str().as_bytes())
            .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        let rc = unsafe { libc::access(c_path.as_ptr(), libc::W_OK) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(unix))]
    {
        let meta = fs::metadata(dir)?;
        if meta.permissions().readonly() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "directory is read-only",
            ));
        }
        Ok(())
    }
}

fn is_fallback_root_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(unix)]
    if matches!(
        err.raw_os_error(),
        Some(libc::EACCES | libc::EPERM | libc::EROFS)
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(err.raw_os_error(), Some(5 | 19)) {
        // ERROR_ACCESS_DENIED (5), ERROR_WRITE_PROTECT (19)
        return true;
    }
    matches!(os_error_code(err), "EACCES" | "EPERM" | "EROFS")
}

fn ensure_root_err(err: &io::Error, context: &'static str) -> EnsureRootOutput {
    let code = os_error_code(err);
    EnsureRootOutput {
        ok: false,
        root: None,
        error_code: Some(code.to_string()),
        error_message: Some(format!("{context} ({code})")),
    }
}

pub(crate) fn ensure_root(req: &EnsureRootInput, is_windows: bool) -> EnsureRootOutput {
    if let Some(root) = req.root.as_deref() {
        if let Err(err) = fs::create_dir_all(root) {
            return ensure_root_err(&err, "Could not create worktree root");
        }
        let Some(canon) = canonicalize_path(root, is_windows) else {
            return EnsureRootOutput {
                ok: false,
                root: None,
                error_code: Some("ENOENT".to_string()),
                error_message: Some("Could not canonicalize worktree root".to_string()),
            };
        };
        return EnsureRootOutput {
            ok: true,
            root: Some(canon),
            error_code: None,
            error_message: None,
        };
    }

    if let Some(beside) = req.beside.as_deref() {
        match fs::create_dir_all(beside).and_then(|()| check_dir_writable(beside)) {
            Ok(()) => {
                if let Some(canon) = canonicalize_path(beside, is_windows) {
                    return EnsureRootOutput {
                        ok: true,
                        root: Some(canon),
                        error_code: None,
                        error_message: None,
                    };
                }
            }
            Err(err) if is_fallback_root_error(&err) => {}
            Err(err) => return ensure_root_err(&err, "Could not create worktree root"),
        }
    }

    let Some(fallback) = req.fallback.as_deref() else {
        return EnsureRootOutput {
            ok: false,
            root: None,
            error_code: Some("EINVAL".to_string()),
            error_message: Some("Missing fallback worktree root".to_string()),
        };
    };
    if let Err(err) = fs::create_dir_all(fallback) {
        return ensure_root_err(&err, "Could not create fallback worktree root");
    }
    let Some(canon) = canonicalize_path(fallback, is_windows) else {
        return EnsureRootOutput {
            ok: false,
            root: None,
            error_code: Some("ENOENT".to_string()),
            error_message: Some("Could not canonicalize fallback worktree root".to_string()),
        };
    };
    EnsureRootOutput {
        ok: true,
        root: Some(canon),
        error_code: None,
        error_message: None,
    }
}

pub(crate) fn path_state(path: &str) -> PathStateOutput {
    let (exists, error_code, error_message) = match fs::symlink_metadata(path) {
        Ok(_) => (true, None, None),
        Err(err) if matches!(os_error_code(&err), "ENOENT" | "ENOTDIR") => (false, None, None),
        Err(err) => {
            let code = os_error_code(&err);
            (
                false,
                Some(code.to_string()),
                Some(format!("Could not inspect path ({code})")),
            )
        }
    };
    let is_dir = is_directory(path);
    PathStateOutput {
        exists,
        is_directory: is_dir,
        error_code,
        error_message,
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
                "kettu-wt-verify-{}-{}-{id}",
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
    fn parses_dot_git_pointers_with_bom_crlf_and_case() {
        assert_eq!(
            parse_dot_git_pointer("\u{FEFF}GITDIR: C:\\repo\\.git\\worktrees\\step-1\r\nignored"),
            Some("C:\\repo\\.git\\worktrees\\step-1".to_string())
        );
        assert_eq!(parse_dot_git_pointer("gitdir:   \r\n"), None);
        assert_eq!(parse_dot_git_pointer("not a pointer\n"), None);
    }

    #[test]
    fn verifies_linked_dot_git_and_rejects_symlinks_or_missing_targets() {
        let tmp = TempDir::new("dotgit");
        let wt = tmp.0.join("wt");
        let git_dir = tmp.0.join("repo").join(".git").join("worktrees").join("wt");
        fs::create_dir_all(&wt).unwrap();
        fs::create_dir_all(&git_dir).unwrap();

        let is_win = cfg!(windows);
        assert!(matches!(
            verify_dot_git(&wt.to_string_lossy(), is_win),
            VerifyDotGitOutput::Err { .. }
        ));

        fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", git_dir.to_string_lossy()),
        )
        .unwrap();
        assert!(matches!(
            verify_dot_git(&wt.to_string_lossy(), is_win),
            VerifyDotGitOutput::Ok { ok: true, .. }
        ));

        // Broken target fails verification.
        fs::remove_dir_all(&git_dir).unwrap();
        assert!(matches!(
            verify_dot_git(&wt.to_string_lossy(), is_win),
            VerifyDotGitOutput::Err { .. }
        ));

        // Directory `.git` fails linked-worktree pointer verification.
        fs::remove_file(wt.join(".git")).unwrap();
        fs::create_dir_all(wt.join(".git")).unwrap();
        assert!(matches!(
            verify_dot_git(&wt.to_string_lossy(), is_win),
            VerifyDotGitOutput::Err { .. }
        ));
    }

    #[test]
    fn parses_porcelain_worktree_list_and_counts_status_entries() {
        let h1 = "1".repeat(40);
        let h2 = "2".repeat(40);
        let output = [
            "worktree /repo",
            &format!("HEAD {h1}"),
            "branch refs/heads/main",
            "",
            "worktree /repo-worktrees/wt-1",
            &format!("HEAD {h2}"),
            "detached",
            "prunable gitdir file points to non-existent location",
            "",
        ]
        .join("\0");

        let parsed = parse_worktree_list(&output, false, false);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].path, "/repo");
        assert_eq!(parsed[0].head.as_deref(), Some(h1.as_str()));
        assert_eq!(parsed[0].branch.as_deref(), Some("main"));
        assert!(!parsed[0].detached);
        assert!(!parsed[0].prunable);
        assert_eq!(parsed[1].path, "/repo-worktrees/wt-1");
        assert_eq!(parsed[1].branch, None);
        assert!(parsed[1].detached);
        assert!(parsed[1].prunable);

        // Status entry count skips unstaged managed child submodule dirtiness but keeps staged updates and renames.
        let status_out = [
            " M sub-a",
            "M  sub-a",
            "R  new.txt",
            "old.txt",
            "?? untracked.txt",
            "",
        ]
        .join("\0");
        assert_eq!(
            count_status_entries(&status_out, &["sub-a".to_string()], false),
            3
        );
        assert_eq!(count_status_entries(&status_out, &[], false), 4);
    }

    #[test]
    fn enforces_leftover_dir_ownership_and_never_allows_repo_root_or_ancestors() {
        let tmp = TempDir::new("leftover");
        let repo = tmp.0.join("project");
        let beside_wt = tmp.0.join("project-worktrees").join("wt-1");
        let outside = tmp.0.join("unrelated");
        let home = tmp.0.join("home");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&beside_wt).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&home).unwrap();

        let is_win = cfg!(windows);
        let repo_s = repo.to_string_lossy().into_owned();
        let home_s = home.to_string_lossy().into_owned();

        // Repo root and its parent ancestor are never safe leftovers.
        assert!(!is_safe_leftover_dir(
            &IsSafeLeftoverDirInput {
                canonical_repo: repo_s.clone(),
                canonical_repo_root: repo_s.clone(),
                target_path: repo_s.clone(),
                home_dir: home_s.clone(),
                container_root: None,
                platform: String::new(),
            },
            is_win
        ));
        assert!(!is_safe_leftover_dir(
            &IsSafeLeftoverDirInput {
                canonical_repo: repo_s.clone(),
                canonical_repo_root: repo_s.clone(),
                target_path: tmp.0.to_string_lossy().into_owned(),
                home_dir: home_s.clone(),
                container_root: None,
                platform: String::new(),
            },
            is_win
        ));
        // Unrelated directory without gitdir pointer is refused.
        assert!(!is_safe_leftover_dir(
            &IsSafeLeftoverDirInput {
                canonical_repo: repo_s.clone(),
                canonical_repo_root: repo_s.clone(),
                target_path: outside.to_string_lossy().into_owned(),
                home_dir: home_s.clone(),
                container_root: None,
                platform: String::new(),
            },
            is_win
        ));
        // Managed beside worktree directory is allowed.
        assert!(is_safe_leftover_dir(
            &IsSafeLeftoverDirInput {
                canonical_repo: repo_s.clone(),
                canonical_repo_root: repo_s.clone(),
                target_path: beside_wt.to_string_lossy().into_owned(),
                home_dir: home_s.clone(),
                container_root: None,
                platform: String::new(),
            },
            is_win
        ));
        // Custom directory carrying a linked `.git` gitdir pointer file is allowed.
        fs::write(outside.join(".git"), "gitdir: /some/where\n").unwrap();
        assert!(is_safe_leftover_dir(
            &IsSafeLeftoverDirInput {
                canonical_repo: repo_s.clone(),
                canonical_repo_root: repo_s,
                target_path: outside.to_string_lossy().into_owned(),
                home_dir: home_s,
                container_root: None,
                platform: String::new(),
            },
            is_win
        ));
    }
}
