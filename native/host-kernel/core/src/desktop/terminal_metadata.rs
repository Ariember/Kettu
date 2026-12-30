//! Read-only native desktop metadata loader for ordinary local terminal `list`.
//!
//! Mirrors `TerminalService.listProjectMetadata` in `native/desktop/preview/live-terminal.ts`
//! and `resolveTerminalFolders` in `native/desktop/preview/live-terminal-folders.ts`
//! synchronously on a dedicated non-UI host thread.
//!
//! Focused on simple single-root local projects (and linked worktrees outside a single-root
//! project). Multi-root projects, remembered or discovered sub-repositories (`folderKey`
//! workflows), mapped-drive or symlink aliases, secret-bearing script commands, pending
//! profile moves, and corrupt or unreadable project state delegate via `Err("needs_host")`.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value, json};

const NEEDS_HOST: &str = "needs_host";
const HOST_IS_WINDOWS: bool = cfg!(windows);

const PROJECTS_VERSION: u64 = 1;
const MAX_SAFE_INT: u64 = 9_007_199_254_740_991; // 2^53 - 1
const MAX_PROJECTS: usize = 4_096;
const MAX_PROJECTS_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_PATH_UTF16: usize = 32_768;

const MAX_PROJECT_SCRIPTS: usize = 32;
const PROJECT_SCRIPT_ID_MAX: usize = 64;
const PROJECT_SCRIPT_NAME_MAX: usize = 80;
const PROJECT_SCRIPT_COMMAND_MAX: usize = 4_096;
const WIRE_SCRIPT_COMMAND_MAX: usize = 240;

const MAX_LIST_FOLDERS: usize = 24;
const MAX_WORKSPACE_ENTRIES: usize = 8_192;
const MAX_SHALLOW_PROBE_DIRS: usize = 256;

const HOME_SIGN_IN_WORKSPACE: &str = "__kettu_home_sign_in__";
const REMOTE_HOST_PREFIX: &str = "kettu-host:";

const IGNORED_SUBFOLDERS: &[&str] = &[
    ".git",
    "node_modules",
    "target",
    "dist",
    "out",
    ".next",
    ".nuxt",
    "__pycache__",
];

const PROJECT_SCRIPT_ICONS: &[&str] = &[
    "play", "terminal", "hammer", "test", "rocket", "wrench", "bug", "spark",
];

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedScript {
    id: String,
    name: String,
    command: String,
    icon: Option<String>,
}

#[derive(Serialize)]
struct WireProjectScript {
    id: String,
    name: String,
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
}

struct ProjectEntry {
    path: String,
    drive_path: Option<String>,
    extra_folders: Vec<String>,
    ignore_repositories: Vec<String>,
    remembered_repositories: Vec<String>,
    scripts: Vec<ParsedScript>,
    archived: bool,
}

/// Loads `{"scripts":[...],"folders":[...],"folderOptions":[...]}` for an ordinary local
/// terminal `list` request.
///
/// `profile` is the data directory containing `state/projects.json`, `base` is the trusted
/// project path, and `workspace` is the trusted local cwd. Returns `Err("needs_host")`
/// whenever exact fidelity or safety requires the full Node host service.
pub(super) fn metadata(
    profile: &Path,
    base: &Path,
    workspace: &Path,
) -> Result<Value, &'static str> {
    metadata_for_platform(profile, base, workspace, HOST_IS_WINDOWS)
}

fn metadata_for_platform(
    profile: &Path,
    base: &Path,
    workspace: &Path,
    is_windows: bool,
) -> Result<Value, &'static str> {
    let base_str = validate_trusted_local_path(base, is_windows)?;
    let workspace_str = validate_trusted_local_path(workspace, is_windows)?;

    let projects = load_projects(profile, is_windows)?;

    // Reject mapped-drive aliases, secondary roots, and remembered-repo targets.
    for project in &projects {
        if let Some(drive) = project.drive_path.as_deref()
            && (is_folder_within(base_str, drive, is_windows)
                || is_folder_within(workspace_str, drive, is_windows))
        {
            return Err(NEEDS_HOST);
        }
        if !project.archived {
            for folder in &project.extra_folders {
                if same_folder_path(folder, base_str, is_windows)
                    || same_folder_path(folder, workspace_str, is_windows)
                    || is_folder_within(workspace_str, folder, is_windows)
                {
                    return Err(NEEDS_HOST);
                }
            }
            for repo in &project.remembered_repositories {
                let abs = resolve_remembered_path(&project.path, repo, is_windows);
                if same_folder_path(&abs, base_str, is_windows)
                    || same_folder_path(&abs, workspace_str, is_windows)
                {
                    return Err(NEEDS_HOST);
                }
            }
        }
    }

    let base_project = projects
        .iter()
        .find(|p| same_folder_path(&p.path, base_str, is_windows));
    if base_project.is_some_and(|p| p.archived) {
        return Err(NEEDS_HOST);
    }

    // If raw base or workspace did not match directly, verify neither is a symlink/alias
    // pointing at a stored project path in `projects.json`.
    let workspace_exact = projects
        .iter()
        .find(|p| !p.archived && same_folder_path(&p.path, workspace_str, is_windows));
    if base_project.is_none() && canonical_matches_any(base, &projects, is_windows)? {
        return Err(NEEDS_HOST);
    }
    if workspace_exact.is_none() && canonical_matches_any(workspace, &projects, is_windows)? {
        return Err(NEEDS_HOST);
    }

    // Mirror `findMatchingProject`: exact workspace, exact base, or deepest containing root.
    let matched_project = if let Some(exact_ws) = workspace_exact {
        if let Some(bp) = base_project
            && !same_folder_path(&bp.path, &exact_ws.path, is_windows)
        {
            return Err(NEEDS_HOST);
        }
        Some(exact_ws)
    } else if let Some(bp) = base_project {
        Some(bp)
    } else {
        // Without an exact match, check if `base` lies inside another active project where
        // Step 2 (discovered sub-repository match) could select that project.
        if projects.iter().any(|p| {
            !p.archived
                && (is_folder_within(base_str, &p.path, is_windows)
                    || p.extra_folders
                        .iter()
                        .any(|f| is_folder_within(base_str, f, is_windows)))
        }) {
            return Err(NEEDS_HOST);
        }
        deepest_containing_project(&projects, workspace_str, is_windows)
    };

    if let Some(project) = matched_project {
        // Multi-root or remembered-repo projects use `folderOptions` / `folderKey` workflows.
        if !project.extra_folders.is_empty() || !project.remembered_repositories.is_empty() {
            return Err(NEEDS_HOST);
        }
        // When workspace lies within the project root, ensure no shallow sub-repository
        // would populate `folderOptions`. Linked worktrees outside `project.path` stay
        // single-root (`folderOptions: []`) in `resolveTerminalFolders`.
        if is_folder_within(workspace_str, &project.path, is_windows)
            && has_shallow_subrepo(
                Path::new(&project.path),
                &project.ignore_repositories,
                is_windows,
            )?
        {
            return Err(NEEDS_HOST);
        }
    }

    let scripts = match base_project {
        Some(project) => build_wire_scripts(&project.scripts)?,
        None => Vec::new(),
    };
    let folders = list_visible_subfolders(workspace)?;

    Ok(json!({
        "scripts": scripts,
        "folders": folders,
        "folderOptions": [],
    }))
}

// -----------------------------------------------------------------------------
// Path and profile filesystem validation
// -----------------------------------------------------------------------------

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn validate_trusted_local_path<'a>(
    path: &'a Path,
    is_windows: bool,
) -> Result<&'a str, &'static str> {
    let raw = path.to_str().ok_or(NEEDS_HOST)?;
    if raw.is_empty()
        || utf16_len(raw) > MAX_PATH_UTF16
        || raw.chars().any(char::is_control)
        || raw == HOME_SIGN_IN_WORKSPACE
        || raw.starts_with(REMOTE_HOST_PREFIX)
    {
        return Err(NEEDS_HOST);
    }
    let stripped = if is_windows {
        strip_windows_prefix(raw)
    } else {
        Cow::Borrowed(raw)
    };
    if !is_absolute_path(&stripped, is_windows) {
        return Err(NEEDS_HOST);
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(NEEDS_HOST);
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if is_symlink_or_reparse(&meta) => return Err(NEEDS_HOST),
        Ok(_) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(NEEDS_HOST),
    }
    Ok(raw)
}

fn validate_profile_root(profile: &Path) -> Result<bool, &'static str> {
    let raw = profile.to_str().ok_or(NEEDS_HOST)?;
    if raw.is_empty() || utf16_len(raw) > MAX_PATH_UTF16 || raw.chars().any(char::is_control) {
        return Err(NEEDS_HOST);
    }
    match fs::symlink_metadata(profile) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                return Err(NEEDS_HOST);
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err(NEEDS_HOST),
    }
}

fn probe_rel_entry(
    profile: &Path,
    segments: &[&str],
) -> Result<Option<(PathBuf, fs::Metadata)>, &'static str> {
    if segments.is_empty() {
        return Err(NEEDS_HOST);
    }
    let mut current = profile.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        if seg.is_empty()
            || *seg == "."
            || *seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
            || seg.contains('\0')
        {
            return Err(NEEDS_HOST);
        }
        current.push(seg);
        let is_last = idx + 1 == segments.len();
        match fs::symlink_metadata(&current) {
            Ok(meta) => {
                if is_symlink_or_reparse(&meta) {
                    return Err(NEEDS_HOST);
                }
                if !is_last {
                    if !meta.is_dir() {
                        return Err(NEEDS_HOST);
                    }
                } else {
                    return Ok(Some((current, meta)));
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(NEEDS_HOST),
        }
    }
    Ok(None)
}

fn open_safe_regular_file(path: &Path, lstat_meta: &fs::Metadata) -> Result<File, &'static str> {
    if is_symlink_or_reparse(lstat_meta) || !lstat_meta.is_file() {
        return Err(NEEDS_HOST);
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|_| NEEDS_HOST)?;
    let opened_meta = file.metadata().map_err(|_| NEEDS_HOST)?;
    if is_symlink_or_reparse(&opened_meta) || !opened_meta.is_file() {
        return Err(NEEDS_HOST);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened_meta.dev() != lstat_meta.dev() || opened_meta.ino() != lstat_meta.ino() {
            return Err(NEEDS_HOST);
        }
    }
    Ok(file)
}

fn read_safe_json(
    profile: &Path,
    segments: &[&str],
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    let Some((path, meta)) = probe_rel_entry(profile, segments)? else {
        return Ok(None);
    };
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err(NEEDS_HOST);
    }
    let file = open_safe_regular_file(&path, &meta)?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| NEEDS_HOST)?;
    if buf.len() > max_bytes {
        return Err(NEEDS_HOST);
    }
    let value: Value = serde_json::from_slice(&buf).map_err(|_| NEEDS_HOST)?;
    Ok(Some(value))
}

fn load_projects(profile: &Path, is_windows: bool) -> Result<Vec<ProjectEntry>, &'static str> {
    if !validate_profile_root(profile)? {
        return Ok(Vec::new());
    }
    let Some((_, state_meta)) = probe_rel_entry(profile, &["state"])? else {
        return Ok(Vec::new());
    };
    if !state_meta.is_dir() {
        return Err(NEEDS_HOST);
    }
    // Pending project moves require Node settlement before trusting `projects.json`.
    if probe_rel_entry(profile, &["state", "project-move"])?.is_some()
        || probe_rel_entry(profile, &["state", "project-move-request.json"])?.is_some()
    {
        return Err(NEEDS_HOST);
    }
    let Some(raw) = read_safe_json(
        profile,
        &["state", "projects.json"],
        MAX_PROJECTS_JSON_BYTES,
    )?
    else {
        return Ok(Vec::new());
    };
    parse_projects_file(&raw, is_windows)
}

// -----------------------------------------------------------------------------
// Parsing `state/projects.json` and project scripts
// -----------------------------------------------------------------------------

fn parse_projects_file(raw: &Value, is_windows: bool) -> Result<Vec<ProjectEntry>, &'static str> {
    let obj = raw.as_object().ok_or(NEEDS_HOST)?;
    if obj.get("version").and_then(json_safe_nonneg_u64) != Some(PROJECTS_VERSION) {
        return Err(NEEDS_HOST);
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(NEEDS_HOST)?;
    if list.len() > MAX_PROJECTS {
        return Err(NEEDS_HOST);
    }

    let mut seen_keys = HashSet::with_capacity(list.len());
    let mut projects = Vec::with_capacity(list.len());

    for item in list {
        let rec = item.as_object().ok_or(NEEDS_HOST)?;
        let path_str = rec.get("path").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
        let _name = rec.get("name").and_then(Value::as_str).ok_or(NEEDS_HOST)?;
        let _added_at = rec
            .get("addedAt")
            .and_then(json_time_f64)
            .ok_or(NEEDS_HOST)?;
        let _last_opened_at = rec
            .get("lastOpenedAt")
            .and_then(json_time_f64)
            .ok_or(NEEDS_HOST)?;

        if path_str.is_empty()
            || utf16_len(path_str) > MAX_PATH_UTF16
            || path_str.chars().any(char::is_control)
            || !is_absolute_path(path_str, is_windows)
        {
            return Err(NEEDS_HOST);
        }

        let key = normalize_folder_path_key(path_str, is_windows);
        if !seen_keys.insert(key.clone()) {
            // Duplicate project entries require Node's merge + backup workflow.
            return Err(NEEDS_HOST);
        }

        let drive_path = rec
            .get("drivePath")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let archived = rec.get("archivedAt").and_then(json_time_f64).is_some();

        let mut seen_folders = HashSet::new();
        seen_folders.insert(key);
        let mut extra_folders = Vec::new();
        if let Some(arr) = rec.get("folders").and_then(Value::as_array) {
            for entry in arr {
                let Some(folder) = entry.as_str() else {
                    continue;
                };
                if folder.is_empty() {
                    continue;
                }
                if utf16_len(folder) > MAX_PATH_UTF16
                    || folder.chars().any(char::is_control)
                    || !is_absolute_path(folder, is_windows)
                {
                    return Err(NEEDS_HOST);
                }
                let fkey = normalize_folder_path_key(folder, is_windows);
                if seen_folders.insert(fkey) {
                    extra_folders.push(folder.to_owned());
                }
            }
        }

        let mut ignore_repositories = Vec::new();
        if let Some(arr) = rec.get("ignoreRepositories").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for entry in arr {
                let Some(s) = entry.as_str() else {
                    continue;
                };
                let Some(norm) = normalize_repository_path(s) else {
                    continue;
                };
                let rkey = relative_key(&norm, is_windows);
                if seen.insert(rkey) {
                    ignore_repositories.push(norm);
                }
            }
        }

        let mut remembered_repositories = Vec::new();
        if let Some(arr) = rec.get("rememberedRepositories").and_then(Value::as_array) {
            let mut seen = HashSet::new();
            for entry in arr {
                let Some(s) = entry.as_str() else {
                    continue;
                };
                if let Some(norm) = normalize_repository_path(s) {
                    let rkey = format!("rel:{}", relative_key(&norm, is_windows));
                    if seen.insert(rkey) {
                        remembered_repositories.push(norm);
                    }
                } else if is_absolute_path(s, is_windows)
                    && extra_folders
                        .iter()
                        .any(|f| is_folder_within(s, f, is_windows))
                {
                    let rkey = format!("abs:{}", normalize_folder_path_key(s, is_windows));
                    if seen.insert(rkey) {
                        remembered_repositories.push(s.to_owned());
                    }
                }
            }
        }

        let scripts = parse_project_scripts(rec.get("scripts"));

        projects.push(ProjectEntry {
            path: path_str.to_owned(),
            drive_path,
            extra_folders,
            ignore_repositories,
            remembered_repositories,
            scripts,
            archived,
        });
    }

    Ok(projects)
}

fn parse_project_scripts(value: Option<&Value>) -> Vec<ParsedScript> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut scripts = Vec::new();
    for item in list {
        if scripts.len() >= MAX_PROJECT_SCRIPTS {
            break;
        }
        let Some(script) = validate_project_script(item) else {
            continue;
        };
        if seen.insert(script.id.clone()) {
            scripts.push(script);
        }
    }
    scripts
}

fn validate_project_script(value: &Value) -> Option<ParsedScript> {
    let rec: &Map<String, Value> = value.as_object()?;

    let id = rec.get("id")?.as_str()?;
    if id.is_empty()
        || id.len() > PROJECT_SCRIPT_ID_MAX
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }

    let raw_name = rec.get("name")?.as_str()?;
    let trimmed_name = js_trim(raw_name);
    let name_len = utf16_len(trimmed_name);
    if name_len == 0
        || name_len > PROJECT_SCRIPT_NAME_MAX
        || trimmed_name
            .chars()
            .any(|c| is_name_control_char(c) || is_invisible_char(c))
    {
        return None;
    }

    let raw_command = rec.get("command")?.as_str()?;
    let normalized_owned = raw_command.replace("\r\n", "\n");
    let normalized_command = js_trim(&normalized_owned);
    let cmd_len = utf16_len(normalized_command);
    if cmd_len == 0
        || cmd_len > PROJECT_SCRIPT_COMMAND_MAX
        || normalized_command
            .chars()
            .any(|c| is_reply_control_char(c) || is_invisible_char(c))
    {
        return None;
    }

    let icon = match rec.get("icon") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if PROJECT_SCRIPT_ICONS.contains(&s.as_str()) => Some(s.clone()),
        Some(_) => return None,
    };

    Some(ParsedScript {
        id: id.to_owned(),
        name: trimmed_name.to_owned(),
        command: normalized_command.to_owned(),
        icon,
    })
}

fn build_wire_scripts(scripts: &[ParsedScript]) -> Result<Vec<WireProjectScript>, &'static str> {
    let mut out = Vec::with_capacity(scripts.len());
    for script in scripts {
        if may_contain_secret(&script.command) {
            return Err(NEEDS_HOST);
        }
        let command = slice_utf16_exact(&script.command, WIRE_SCRIPT_COMMAND_MAX)
            .ok_or(NEEDS_HOST)?
            .to_owned();
        out.push(WireProjectScript {
            id: script.id.clone(),
            name: script.name.clone(),
            command,
            icon: script.icon.clone(),
        });
    }
    Ok(out)
}

// Conservative superset of `createRedactor()` patterns in `src/shared/log/redact.ts`.
// Any command that could be transformed by `redactTerminalText` delegates to Node so
// secrets are never leaked and redaction stays byte-for-byte identical.
fn may_contain_secret(text: &str) -> bool {
    if text.contains("PRIVATE KEY")
        || text.contains("Bearer")
        || text.contains("Basic")
        || text.contains("sk-")
        || text.contains("ghp_")
        || text.contains("gho_")
        || text.contains("ghu_")
        || text.contains("ghs_")
        || text.contains("ghr_")
        || text.contains("github_pat_")
        || text.contains("AKIA")
        || text.contains("ASIA")
        || text.contains(".eyJ")
        || (text.contains("://") && text.contains('@'))
    {
        return true;
    }
    if text.contains(':') || text.contains('=') {
        const KEYWORDS: &[&[u8]] = &[
            b"key",
            b"secret",
            b"token",
            b"pass",
            b"pwd",
            b"credential",
            b"cookie",
            b"bearer",
            b"auth",
            b"session",
        ];
        if KEYWORDS.iter().any(|kw| contains_ascii_ci(text, kw)) {
            return true;
        }
    }
    false
}

// -----------------------------------------------------------------------------
// Shallow repository probe and visible workspace subfolder listing
// -----------------------------------------------------------------------------

fn has_shallow_subrepo(
    project_root: &Path,
    ignore_repositories: &[String],
    is_windows: bool,
) -> Result<bool, &'static str> {
    match fs::symlink_metadata(project_root) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(NEEDS_HOST);
            }
            if !meta.is_dir() {
                return Ok(false);
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(NEEDS_HOST),
    }

    let ignored: HashSet<String> = ignore_repositories
        .iter()
        .map(|rel| relative_key(rel, is_windows))
        .collect();

    let level1 = fs::read_dir(project_root).map_err(|_| NEEDS_HOST)?;
    let mut probed: usize = 0;
    let mut plain_dirs: Vec<(String, PathBuf)> = Vec::new();

    for entry_res in level1 {
        let entry = entry_res.map_err(|_| NEEDS_HOST)?;
        let Some((name, child_path)) = shallow_candidate_dir(&entry)? else {
            continue;
        };
        probed += 1;
        if probed > MAX_SHALLOW_PROBE_DIRS {
            return Err(NEEDS_HOST);
        }
        match probe_git_marker(&child_path)? {
            GitMarker::Present => {
                if !ignored.contains(&relative_key(&name, is_windows)) {
                    return Ok(true);
                }
            }
            GitMarker::Absent => plain_dirs.push((name, child_path)),
        }
    }

    for (parent_name, parent_path) in plain_dirs {
        let level2 = fs::read_dir(&parent_path).map_err(|_| NEEDS_HOST)?;
        for entry_res in level2 {
            let entry = entry_res.map_err(|_| NEEDS_HOST)?;
            let Some((child_name, child_path)) = shallow_candidate_dir(&entry)? else {
                continue;
            };
            probed += 1;
            if probed > MAX_SHALLOW_PROBE_DIRS {
                return Err(NEEDS_HOST);
            }
            if probe_git_marker(&child_path)? == GitMarker::Present {
                let rel = format!("{parent_name}/{child_name}");
                if !ignored.contains(&relative_key(&rel, is_windows)) {
                    return Ok(true);
                }
            }
        }
    }

    Ok(false)
}

#[derive(PartialEq, Eq)]
enum GitMarker {
    Present,
    Absent,
}

fn probe_git_marker(dir: &Path) -> Result<GitMarker, &'static str> {
    match fs::symlink_metadata(dir.join(".git")) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(NEEDS_HOST);
            }
            if meta.is_dir() || meta.is_file() {
                Ok(GitMarker::Present)
            } else {
                Err(NEEDS_HOST)
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(GitMarker::Absent),
        Err(_) => Err(NEEDS_HOST),
    }
}

fn shallow_candidate_dir(entry: &fs::DirEntry) -> Result<Option<(String, PathBuf)>, &'static str> {
    let ft = entry.file_type().map_err(|_| NEEDS_HOST)?;
    if !ft.is_dir() || ft.is_symlink() {
        return Ok(None);
    }
    let name = entry.file_name().into_string().map_err(|_| NEEDS_HOST)?;
    if name.starts_with('.') || name == "node_modules" {
        return Ok(None);
    }
    let path = entry.path();
    #[cfg(windows)]
    {
        let meta = fs::symlink_metadata(&path).map_err(|_| NEEDS_HOST)?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Ok(None);
        }
    }
    Ok(Some((name, path)))
}

fn list_visible_subfolders(workspace: &Path) -> Result<Vec<String>, &'static str> {
    match fs::symlink_metadata(workspace) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err(NEEDS_HOST);
            }
            if !meta.is_dir() {
                return Ok(Vec::new());
            }
        }
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::NotFound | ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(Vec::new());
        }
        Err(_) => return Err(NEEDS_HOST),
    }

    let entries = match fs::read_dir(workspace) {
        Ok(entries) => entries,
        Err(_) => return Ok(Vec::new()),
    };

    let mut seen: usize = 0;
    let mut folders = Vec::new();
    for entry_res in entries {
        seen += 1;
        if seen > MAX_WORKSPACE_ENTRIES {
            return Err(NEEDS_HOST);
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() || ft.is_symlink() {
            continue;
        }
        let name = entry.file_name().into_string().map_err(|_| NEEDS_HOST)?;
        if name.is_empty() || name.starts_with('.') || IGNORED_SUBFOLDERS.contains(&name.as_str()) {
            continue;
        }
        if name.chars().any(char::is_control) {
            return Err(NEEDS_HOST);
        }
        #[cfg(windows)]
        {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if is_symlink_or_reparse(&meta) || !meta.is_dir() {
                continue;
            }
        }
        folders.push(name);
    }

    folders.sort_by(|a, b| cmp_locale_like(a, b));
    folders.truncate(MAX_LIST_FOLDERS);
    Ok(folders)
}

// -----------------------------------------------------------------------------
// Path matching, string sanitization, and collation helpers
// -----------------------------------------------------------------------------

fn deepest_containing_project<'a>(
    projects: &'a [ProjectEntry],
    workspace: &str,
    is_windows: bool,
) -> Option<&'a ProjectEntry> {
    let mut best: Option<(&'a ProjectEntry, usize)> = None;
    for project in projects {
        if project.archived {
            continue;
        }
        if is_folder_within(workspace, &project.path, is_windows) {
            let len = normalize_folder_path_key(&project.path, is_windows).len();
            if best.is_none_or(|(_, best_len)| len > best_len) {
                best = Some((project, len));
            }
        }
    }
    best.map(|(p, _)| p)
}

fn canonical_matches_any(
    path: &Path,
    projects: &[ProjectEntry],
    is_windows: bool,
) -> Result<bool, &'static str> {
    if projects.is_empty() {
        return Ok(false);
    }
    let Ok(canon) = fs::canonicalize(path) else {
        return Ok(false);
    };
    let canon_str = canon.to_str().ok_or(NEEDS_HOST)?;
    Ok(projects.iter().any(|p| {
        same_folder_path(&p.path, canon_str, is_windows)
            || p.drive_path
                .as_deref()
                .is_some_and(|d| same_folder_path(d, canon_str, is_windows))
            || p.extra_folders
                .iter()
                .any(|f| same_folder_path(f, canon_str, is_windows))
    }))
}

fn resolve_remembered_path(project_path: &str, repo: &str, is_windows: bool) -> String {
    if is_absolute_path(repo, is_windows) {
        return repo.to_owned();
    }
    let trimmed = project_path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        format!("/{repo}")
    } else {
        format!("{trimmed}/{repo}")
    }
}

fn strip_windows_prefix(value: &str) -> Cow<'_, str> {
    let bytes = value.as_bytes();
    if bytes.len() >= 8
        && bytes.starts_with(b"\\\\?\\")
        && bytes[4..8].eq_ignore_ascii_case(b"UNC\\")
    {
        return Cow::Owned(format!("\\\\{}", &value[8..]));
    }
    if let Some(rest) = value.strip_prefix("\\\\?\\") {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(value)
}

fn is_absolute_path(value: &str, is_windows: bool) -> bool {
    if !is_windows {
        return value.starts_with('/');
    }
    let bytes = value.as_bytes();
    let is_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let is_unc = bytes.len() >= 3
        && matches!(bytes[0], b'\\' | b'/')
        && matches!(bytes[1], b'\\' | b'/')
        && !matches!(bytes[2], b'\\' | b'/');
    is_drive || is_unc
}

fn is_windows_style_path(value: &str, is_windows: bool) -> bool {
    let bytes = value.as_bytes();
    is_windows
        || value.contains('\\')
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'/')
}

fn normalize_folder_path_key(value: &str, is_windows: bool) -> String {
    let stripped = if is_windows {
        strip_windows_prefix(value)
    } else {
        Cow::Borrowed(value)
    };
    let windows = is_windows_style_path(&stripped, is_windows);
    let mut slashed = stripped.replace('\\', "/");
    let is_drive_root = slashed.len() == 3
        && slashed.as_bytes()[0].is_ascii_alphabetic()
        && slashed.as_bytes()[1] == b':'
        && slashed.as_bytes()[2] == b'/';
    if slashed.len() > 1 && !is_drive_root {
        while slashed.len() > 1 && slashed.ends_with('/') {
            slashed.pop();
        }
    }
    if windows {
        slashed.to_lowercase()
    } else {
        slashed
    }
}

fn same_folder_path(a: &str, b: &str, is_windows: bool) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    normalize_folder_path_key(a, is_windows) == normalize_folder_path_key(b, is_windows)
}

fn is_folder_within(target: &str, root: &str, is_windows: bool) -> bool {
    let target_key = normalize_folder_path_key(target, is_windows);
    let root_key = normalize_folder_path_key(root, is_windows);
    if target_key == root_key {
        return true;
    }
    if root_key.ends_with('/') {
        target_key.starts_with(&root_key)
    } else {
        target_key.len() > root_key.len()
            && target_key.starts_with(&root_key)
            && target_key.as_bytes()[root_key.len()] == b'/'
    }
}

fn normalize_repository_path(value: &str) -> Option<String> {
    if value.contains('\0') {
        return None;
    }
    let slashed = value.replace('\\', "/");
    let bytes = slashed.as_bytes();
    if slashed.starts_with('/')
        || (bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    {
        return None;
    }
    let mut segments = Vec::new();
    for seg in slashed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        segments.push(seg);
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("/"))
    }
}

fn relative_key(value: &str, is_windows: bool) -> String {
    if is_windows {
        value.to_lowercase()
    } else {
        value.to_owned()
    }
}

fn json_safe_nonneg_u64(value: &Value) -> Option<u64> {
    let num = value.as_number()?;
    if let Some(u) = num.as_u64() {
        return (u <= MAX_SAFE_INT).then_some(u);
    }
    if let Some(i) = num.as_i64() {
        return (i >= 0 && (i as u64) <= MAX_SAFE_INT).then_some(i as u64);
    }
    let f = num.as_f64()?;
    if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64 {
        Some(f as u64)
    } else {
        None
    }
}

fn json_time_f64(value: &Value) -> Option<f64> {
    let f = value.as_f64()?;
    (f.is_finite() && f >= 0.0).then_some(f)
}

fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().map(char::len_utf16).sum()
    }
}

// Returns `None` only when `max_units` splits a non-BMP surrogate pair, in which case
// the caller delegates rather than differing from JS `String.prototype.slice`.
fn slice_utf16_exact(s: &str, max_units: usize) -> Option<&str> {
    let mut units = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        let w = ch.len_utf16();
        if units + w > max_units {
            return (units == max_units).then_some(&s[..byte_idx]);
        }
        units += w;
    }
    Some(s)
}

fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

fn is_name_control_char(c: char) -> bool {
    matches!(c, '\u{0000}'..='\u{001f}' | '\u{007f}'..='\u{009f}')
}

fn is_reply_control_char(c: char) -> bool {
    matches!(
        c,
        '\u{0000}'..='\u{0008}' | '\u{000b}'..='\u{001f}' | '\u{007f}'..='\u{009f}'
    )
}

fn is_invisible_char(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{061c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
    )
}

fn contains_ascii_ci(haystack: &str, needle_lower: &[u8]) -> bool {
    haystack
        .as_bytes()
        .windows(needle_lower.len())
        .any(|w| w.eq_ignore_ascii_case(needle_lower))
}

fn char_primary_key(c: char) -> u32 {
    if c.is_ascii() {
        match c as u8 {
            b' ' => 0x0001_0000,
            b'-' => 0x0001_0010,
            b'_' => 0x0001_0011,
            b'.' => 0x0001_0012,
            b'0'..=b'9' => 0x0002_0000 + u32::from(c as u8 - b'0'),
            b'a'..=b'z' => 0x0003_0000 + u32::from(c as u8 - b'a'),
            b'A'..=b'Z' => 0x0003_0000 + u32::from(c as u8 - b'A'),
            other => 0x0001_0100 + u32::from(other),
        }
    } else {
        let lower = c.to_lowercase().next().unwrap_or(c);
        0x0004_0000 + u32::from(lower)
    }
}

fn char_tertiary_key(c: char) -> u32 {
    if c.is_ascii_lowercase() {
        0
    } else if c.is_ascii_uppercase() {
        1
    } else {
        2 + u32::from(c)
    }
}

fn cmp_locale_like(a: &str, b: &str) -> Ordering {
    a.chars()
        .map(char_primary_key)
        .cmp(b.chars().map(char_primary_key))
        .then_with(|| {
            a.chars()
                .map(char_tertiary_key)
                .cmp(b.chars().map(char_tertiary_key))
        })
        .then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let ts = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir().join(format!(
                "kettu-term-meta-{label}-{}-{ts}-{n}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create temp dir");
            let canonical = fs::canonicalize(&dir).unwrap_or(dir);
            let clean = canonical
                .to_str()
                .map(|s| PathBuf::from(strip_windows_prefix(s).into_owned()))
                .unwrap_or(canonical);
            Self { path: clean }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_projects_json(profile: &Path, body: &Value) {
        let state = profile.join("state");
        fs::create_dir_all(&state).expect("create state dir");
        fs::write(
            state.join("projects.json"),
            serde_json::to_vec(body).expect("serialize projects.json"),
        )
        .expect("write projects.json");
    }

    fn project_record(path: &Path, extra: Value) -> Value {
        let mut obj = json!({
            "path": path.to_str().expect("utf8 path"),
            "name": path.file_name().and_then(|n| n.to_str()).unwrap_or("repo"),
            "addedAt": 1_700_000_000_000u64,
            "lastOpenedAt": 1_700_000_000_000u64,
        });
        if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        obj
    }

    #[test]
    fn single_root_returns_sanitized_scripts_and_visible_folders() {
        let root = TempDir::new("single-root");
        let profile = root.path().join("profile");
        let workspace = root.path().join("app");
        fs::create_dir_all(&workspace).unwrap();
        for name in [
            "src",
            "Apps",
            "packages",
            ".git",
            ".hidden",
            "node_modules",
            "target",
            "dist",
            "out",
            "__pycache__",
        ] {
            fs::create_dir_all(workspace.join(name)).unwrap();
        }
        fs::write(workspace.join("README.md"), "hi").unwrap();

        let long_cmd = "a".repeat(300);
        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&workspace, json!({
                    "scripts": [
                        { "id": "dev", "name": "  Dev  ", "command": "pnpm dev\r\n", "icon": "play" },
                        { "id": "dev", "name": "Dup", "command": "echo dup" },
                        { "id": "bad id!", "name": "Bad", "command": "echo bad" },
                        { "id": "bad-icon", "name": "BadIcon", "command": "echo x", "icon": "unknown" },
                        { "id": "long", "name": "Long", "command": long_cmd, "icon": null }
                    ]
                }))]
            }),
        );

        let result = metadata(&profile, &workspace, &workspace).expect("metadata");
        assert_eq!(result["folderOptions"], json!([]));
        assert_eq!(result["folders"], json!(["Apps", "packages", "src"]));
        assert_eq!(
            result["scripts"],
            json!([
                { "id": "dev", "name": "Dev", "command": "pnpm dev", "icon": "play" },
                { "id": "long", "name": "Long", "command": "a".repeat(240) }
            ])
        );
    }

    #[test]
    fn folders_are_capped_at_24_and_missing_profile_degrades_cleanly() {
        let root = TempDir::new("cap-24");
        let missing_profile = root.path().join("no-profile-yet");
        let workspace = root.path().join("ws");
        fs::create_dir_all(&workspace).unwrap();
        for idx in 0..30 {
            fs::create_dir_all(workspace.join(format!("dir-{idx:02}"))).unwrap();
        }

        let result = metadata(&missing_profile, &workspace, &workspace).expect("metadata");
        assert_eq!(result["scripts"], json!([]));
        assert_eq!(result["folderOptions"], json!([]));
        let folders = result["folders"].as_array().expect("folders array");
        assert_eq!(folders.len(), MAX_LIST_FOLDERS);
        assert_eq!(folders[0], "dir-00");
        assert_eq!(folders[23], "dir-23");
    }

    #[test]
    fn secret_bearing_script_command_delegates_to_host() {
        let root = TempDir::new("secret-script");
        let profile = root.path().join("profile");
        let workspace = root.path().join("app");
        fs::create_dir_all(&workspace).unwrap();

        for secret_cmd in [
            "API_KEY=supersecretvalue pnpm dev",
            "curl -H \"Authorization: Bearer abcdef123456\" http://localhost",
            "echo sk-1234567890abcdef1234",
            "curl https://alice:secretpass@example.com/hook",
        ] {
            write_projects_json(
                &profile,
                &json!({
                    "version": 1,
                    "projects": [project_record(&workspace, json!({
                        "scripts": [{ "id": "s1", "name": "Run", "command": secret_cmd }]
                    }))]
                }),
            );
            assert_eq!(metadata(&profile, &workspace, &workspace), Err(NEEDS_HOST));
        }
    }

    #[test]
    fn multi_root_and_remembered_repo_projects_delegate() {
        let root = TempDir::new("multi-root");
        let profile = root.path().join("profile");
        let main_app = root.path().join("main-app");
        let added_lib = root.path().join("shared-lib");
        fs::create_dir_all(&main_app).unwrap();
        fs::create_dir_all(&added_lib).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&main_app, json!({
                    "folders": [added_lib.to_str().unwrap()]
                }))]
            }),
        );
        assert_eq!(metadata(&profile, &main_app, &main_app), Err(NEEDS_HOST));
        assert_eq!(metadata(&profile, &main_app, &added_lib), Err(NEEDS_HOST));

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&main_app, json!({
                    "rememberedRepositories": ["packages/api"]
                }))]
            }),
        );
        assert_eq!(metadata(&profile, &main_app, &main_app), Err(NEEDS_HOST));
    }

    #[test]
    fn shallow_subrepo_delegates_unless_ignored() {
        let root = TempDir::new("subrepo");
        let profile = root.path().join("profile");
        let project = root.path().join("monorepo");
        let sub_api = project.join("packages").join("api");
        fs::create_dir_all(sub_api.join(".git")).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({}))]
            }),
        );
        assert_eq!(metadata(&profile, &project, &project), Err(NEEDS_HOST));

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({
                    "ignoreRepositories": ["packages/api"]
                }))]
            }),
        );
        let result = metadata(&profile, &project, &project).expect("ignored subrepo ok");
        assert_eq!(result["folderOptions"], json!([]));
        assert_eq!(result["folders"], json!(["packages"]));
    }

    #[test]
    fn linked_worktree_outside_single_root_keeps_scripts_and_empty_folder_options() {
        let root = TempDir::new("worktree");
        let profile = root.path().join("profile");
        let project = root.path().join("repo");
        let worktree = root.path().join("repo-wt");
        fs::create_dir_all(project.join("packages").join("sub").join(".git")).unwrap();
        fs::create_dir_all(worktree.join("wt-dir")).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({
                    "scripts": [{ "id": "test", "name": "Test", "command": "cargo test", "icon": "test" }]
                }))]
            }),
        );

        let result = metadata(&profile, &project, &worktree).expect("worktree metadata");
        assert_eq!(result["folderOptions"], json!([]));
        assert_eq!(result["folders"], json!(["wt-dir"]));
        assert_eq!(
            result["scripts"],
            json!([{ "id": "test", "name": "Test", "command": "cargo test", "icon": "test" }])
        );
    }

    #[test]
    fn pending_move_archived_and_invalid_inputs_delegate() {
        let root = TempDir::new("safety");
        let profile = root.path().join("profile");
        let project = root.path().join("repo");
        fs::create_dir_all(&project).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({}))]
            }),
        );
        fs::write(
            profile.join("state").join("project-move-request.json"),
            "{}",
        )
        .unwrap();
        assert_eq!(metadata(&profile, &project, &project), Err(NEEDS_HOST));
        fs::remove_file(profile.join("state").join("project-move-request.json")).unwrap();

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({ "archivedAt": 1_700_000_000_001u64 }))]
            }),
        );
        assert_eq!(metadata(&profile, &project, &project), Err(NEEDS_HOST));

        assert_eq!(
            metadata(&profile, Path::new("relative/path"), &project),
            Err(NEEDS_HOST)
        );
        assert_eq!(
            metadata(&profile, &project, Path::new(HOME_SIGN_IN_WORKSPACE)),
            Err(NEEDS_HOST)
        );
        assert_eq!(
            metadata(&profile, &project, Path::new("kettu-host:abc/repo")),
            Err(NEEDS_HOST)
        );

        // Corrupt JSON, wrong version, duplicate projects, and drivePath aliases delegate.
        fs::write(profile.join("state").join("projects.json"), b"{bad json").unwrap();
        assert_eq!(metadata(&profile, &project, &project), Err(NEEDS_HOST));

        write_projects_json(
            &profile,
            &json!({ "version": 2, "projects": [project_record(&project, json!({}))] }),
        );
        assert_eq!(metadata(&profile, &project, &project), Err(NEEDS_HOST));

        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [
                    project_record(&project, json!({})),
                    project_record(&project, json!({}))
                ]
            }),
        );
        assert_eq!(metadata(&profile, &project, &project), Err(NEEDS_HOST));

        let alias_drive = root.path().join("mapped-drive");
        write_projects_json(
            &profile,
            &json!({
                "version": 1,
                "projects": [project_record(&project, json!({
                    "drivePath": alias_drive.to_str().unwrap()
                }))]
            }),
        );
        assert_eq!(
            metadata(&profile, &alias_drive, &alias_drive),
            Err(NEEDS_HOST)
        );

        // Non-existent workspace degrades cleanly to empty `folders` when project is simple.
        let missing_ws = root.path().join("virtual-ws");
        write_projects_json(&profile, &json!({ "version": 1, "projects": [] }));
        let virtual_res = metadata(&profile, &missing_ws, &missing_ws).expect("virtual workspace");
        assert_eq!(virtual_res["folders"], json!([]));
        assert_eq!(virtual_res["scripts"], json!([]));
        assert_eq!(virtual_res["folderOptions"], json!([]));
    }

    #[test]
    fn path_normalization_and_locale_ordering_match_js_helpers() {
        assert_eq!(
            strip_windows_prefix("\\\\?\\\u{1f600}abc").as_ref(),
            "\u{1f600}abc"
        );
        assert_eq!(
            strip_windows_prefix(r"\\?\UNC\server\share\repo").as_ref(),
            r"\\server\share\repo"
        );
        assert!(same_folder_path(
            r"\\?\C:\Users\Alice\Repo\",
            "c:/users/alice/repo",
            true
        ));
        assert!(is_folder_within(
            r"C:\Users\Alice\Repo\packages\web",
            r"c:/users/alice/repo",
            true
        ));
        assert!(!is_folder_within(
            r"C:\Users\Alice\Repo2",
            r"C:\Users\Alice\Repo",
            true
        ));
        assert!(!same_folder_path("/Users/Alice", "/users/alice", false));

        // Splitting a non-BMP character across UTF-16 offset 240 returns None (delegates).
        let boundary_cmd = format!("{}\u{1f680}", "x".repeat(239));
        assert_eq!(
            slice_utf16_exact(&boundary_cmd, WIRE_SCRIPT_COMMAND_MAX),
            None
        );
        let fit_cmd = format!("{}\u{1f680}", "x".repeat(238));
        assert_eq!(
            slice_utf16_exact(&fit_cmd, WIRE_SCRIPT_COMMAND_MAX),
            Some(fit_cmd.as_str())
        );

        let mut names = vec!["Beta", "alpha", "Alpha", "_lib", "10-tools", "aa", "Ab"];
        names.sort_by(|a, b| cmp_locale_like(a, b));
        assert_eq!(
            names,
            vec!["_lib", "10-tools", "aa", "Ab", "alpha", "Alpha", "Beta"]
        );
    }
}
