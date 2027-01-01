//! Multi-root workspace resolution, worktree isolation, and encoding-store probes
//! backed by `profile/state/projects.json` and `profile/state/file-encodings.json`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::{MAX_ROOT_LEN, is_absolute_root_path, is_symlink_or_reparse, path_key_for};

const MAX_STORE_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_PROJECT_FOLDERS: usize = 64;
const MAX_PROJECTS: usize = 4_096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkspaceRootEntry {
    pub path: String,
    pub name: String,
    pub hint: Option<String>,
    pub label: String,
    pub is_primary: bool,
}

impl WorkspaceRootEntry {
    pub(super) fn to_value(&self) -> Value {
        json!({
            "path": self.path,
            "name": self.name,
            "hint": self.hint,
            "label": self.label,
            "isPrimary": self.is_primary,
        })
    }
}

fn split_host_prefix(raw: &str) -> (&str, &str) {
    if let Some(rest) = raw.strip_prefix("kettu-host:")
        && rest.len() >= 33
        && rest.as_bytes()[32] == b':'
        && rest.as_bytes()[..32]
            .iter()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        let split_at = "kettu-host:".len() + 33;
        return (&raw[..split_at], &raw[split_at..]);
    }
    ("", raw)
}

fn looks_windows_root(bare: &str) -> bool {
    let bytes = bare.as_bytes();
    (bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || matches!(bytes[2], b'\\' | b'/')))
        || bare.starts_with(r"\\")
}

pub(super) fn normalize_root_for_compare(raw: &str) -> String {
    let (prefix, bare) = split_host_prefix(raw);
    let trimmed = bare.trim_end_matches(['/', '\\']);
    let normalized = if trimmed.is_empty() { bare } else { trimmed };
    if looks_windows_root(normalized) {
        format!("{prefix}{}", normalized.replace('\\', "/").to_lowercase())
    } else {
        format!("{prefix}{normalized}")
    }
}

pub(super) fn same_workspace_root(a: &str, b: &str) -> bool {
    normalize_root_for_compare(a) == normalize_root_for_compare(b)
}

fn root_basename(folder_path: &str) -> String {
    let (_, bare) = split_host_prefix(folder_path);
    let trimmed = bare.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(idx) if idx + 1 < trimmed.len() => trimmed[idx + 1..].to_owned(),
        _ => trimmed.to_owned(),
    }
}

fn root_parent_segment(folder_path: &str) -> Option<String> {
    let (_, bare) = split_host_prefix(folder_path);
    let trimmed = bare.trim_end_matches(['/', '\\']);
    let slash = trimmed.rfind(['/', '\\'])?;
    if slash == 0 {
        return None;
    }
    let parent = &trimmed[..slash];
    let segment = match parent.rfind(['/', '\\']) {
        Some(prev) => &parent[prev + 1..],
        None => parent,
    };
    (!segment.is_empty()).then(|| segment.to_owned())
}

fn single_root(project_path: &str) -> Vec<WorkspaceRootEntry> {
    let name = root_basename(project_path);
    vec![WorkspaceRootEntry {
        path: project_path.to_owned(),
        name: name.clone(),
        hint: None,
        label: name,
        is_primary: true,
    }]
}

fn is_existing_dir(path: &str) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Checks whether `<profile>/state/<filename>` exists without following symlinks/reparse points.
/// Returns `Err("invalid_request")` on malformed inputs, `Err("operation_restricted")` if
/// `profile`, `state/`, or the target entry is a symlink/reparse point or wrong type, and
/// `Err("request_failed")` on I/O inspection failures.
pub(super) fn state_entry_exists(profile: &Path, filename: &str) -> Result<bool, &'static str> {
    if profile.as_os_str().is_empty()
        || profile.to_str().is_some_and(|s| s.contains('\0'))
        || filename.is_empty()
        || filename.contains(['/', '\\', '\0'])
    {
        return Err("invalid_request");
    }
    let profile_meta = match fs::symlink_metadata(profile) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&profile_meta) || !profile_meta.is_dir() {
        return Err("operation_restricted");
    }

    let state_dir = profile.join("state");
    let state_meta = match fs::symlink_metadata(&state_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&state_meta) || !state_meta.is_dir() {
        return Err("operation_restricted");
    }

    let file_path = state_dir.join(filename);
    match fs::symlink_metadata(&file_path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("operation_restricted");
            }
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("request_failed"),
    }
}

/// Reads a profile state JSON file without following symlinks/reparse points on any segment.
/// Returns `Ok(None)` when the file or `state/` directory does not exist, `Err("operation_restricted")`
/// on symlinks/reparse points/wrong entry types/TOCTOU mismatches, and `Err("request_failed")` on
/// unreadable, corrupt, or oversized payloads.
pub(super) fn read_safe_state_json_bounded(
    profile: &Path,
    filename: &str,
    max_bytes: usize,
) -> Result<Option<Value>, &'static str> {
    if profile.as_os_str().is_empty()
        || profile.to_str().is_some_and(|s| s.contains('\0'))
        || filename.is_empty()
        || filename.contains(['/', '\\', '\0'])
    {
        return Err("invalid_request");
    }
    let profile_meta = match fs::symlink_metadata(profile) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&profile_meta) || !profile_meta.is_dir() {
        return Err("operation_restricted");
    }

    let state_dir = profile.join("state");
    let state_meta = match fs::symlink_metadata(&state_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&state_meta) || !state_meta.is_dir() {
        return Err("operation_restricted");
    }

    let file_path = state_dir.join(filename);
    let file_meta = match fs::symlink_metadata(&file_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("request_failed"),
    };
    if is_symlink_or_reparse(&file_meta) || !file_meta.is_file() {
        return Err("operation_restricted");
    }
    if file_meta.len() > max_bytes as u64 {
        return Err("request_failed");
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(&file_path).map_err(|_| "request_failed")?;
    let opened = file.metadata().map_err(|_| "request_failed")?;
    if is_symlink_or_reparse(&opened) || !opened.is_file() {
        return Err("operation_restricted");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if opened.dev() != file_meta.dev() || opened.ino() != file_meta.ino() {
            return Err("operation_restricted");
        }
    }

    let mut buf = Vec::with_capacity((opened.len() as usize).min(max_bytes));
    file.take((max_bytes as u64) + 1)
        .read_to_end(&mut buf)
        .map_err(|_| "request_failed")?;
    if buf.len() > max_bytes {
        return Err("request_failed");
    }
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|_| "request_failed")
}

fn read_safe_state_json(profile: &Path, filename: &str) -> Result<Option<Value>, &'static str> {
    read_safe_state_json_bounded(profile, filename, MAX_STORE_JSON_BYTES)
}

struct StoredProject {
    path: String,
    folders: Vec<String>,
}

fn load_stored_projects(profile: &Path) -> Result<Vec<StoredProject>, &'static str> {
    let Some(raw) = read_safe_state_json(profile, "projects.json")? else {
        return Ok(Vec::new());
    };
    let obj = raw.as_object().ok_or("request_failed")?;
    match obj.get("version").and_then(Value::as_u64) {
        Some(1) => {}
        Some(v) if v > 1 => return Err("unsupported_version"),
        _ => return Err("request_failed"),
    }
    let list = obj
        .get("projects")
        .and_then(Value::as_array)
        .ok_or("request_failed")?;
    if list.len() > MAX_PROJECTS {
        return Err("request_failed");
    }

    let mut seen_projects = HashSet::with_capacity(list.len());
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let rec = item.as_object().ok_or("request_failed")?;
        let path_str = rec
            .get("path")
            .and_then(Value::as_str)
            .ok_or("request_failed")?;
        if path_str.is_empty()
            || path_str.len() > super::MAX_PROJECT_LEN
            || path_str.chars().any(char::is_control)
        {
            return Err("request_failed");
        }
        let key = path_key_for(path_str, cfg!(windows));
        if !seen_projects.insert(key.clone()) {
            return Err("request_failed");
        }

        let mut seen_folders = HashSet::new();
        seen_folders.insert(key);
        let mut folders = Vec::new();
        if let Some(arr) = rec.get("folders").and_then(Value::as_array) {
            for entry in arr {
                if folders.len() >= MAX_PROJECT_FOLDERS {
                    break;
                }
                let Some(folder) = entry.as_str() else {
                    continue;
                };
                if folder.is_empty()
                    || folder.len() > MAX_ROOT_LEN
                    || folder.chars().any(char::is_control)
                {
                    continue;
                }
                let fkey = path_key_for(folder, cfg!(windows));
                if seen_folders.insert(fkey) {
                    folders.push(folder.to_owned());
                }
            }
        }
        out.push(StoredProject {
            path: path_str.to_owned(),
            folders,
        });
    }
    Ok(out)
}

/// Resolves the authorized multi-root folders for `workspace_root`, mirroring
/// `resolveWorkspaceRoots` in `native/desktop/preview/live-files.ts`.
///
/// Worktree sessions (`workspace_root != base`) are strictly isolated to their own single root
/// and never inherit secondary folders from the base project.
pub(super) fn resolve_workspace_roots(
    profile: &Path,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
) -> Result<Vec<WorkspaceRootEntry>, &'static str> {
    let base_str = base.to_str().ok_or("operation_restricted")?;
    let ws_str = workspace_root.to_str().ok_or("operation_restricted")?;
    if !same_workspace_root(base_str, ws_str) {
        return Ok(single_root(project_str));
    }

    let projects = load_stored_projects(profile)?;
    let owner = projects.iter().find(|proj| {
        std::iter::once(proj.path.as_str())
            .chain(proj.folders.iter().map(String::as_str))
            .any(|folder| same_workspace_root(folder, project_str))
    });
    let Some(owner) = owner else {
        return Ok(single_root(project_str));
    };

    let mut available: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let owner_missing = !is_existing_dir(&owner.path);
    for folder in
        std::iter::once(owner.path.as_str()).chain(owner.folders.iter().map(String::as_str))
    {
        if folder.is_empty() || folder.contains('\0') {
            continue;
        }
        let key = normalize_root_for_compare(folder);
        if seen.contains(&key) {
            continue;
        }
        if owner_missing && same_workspace_root(folder, &owner.path) {
            continue;
        }
        if !is_existing_dir(folder) {
            continue;
        }
        seen.insert(key);
        available.push(folder.to_owned());
    }

    if available.len() <= 1 {
        return Ok(single_root(project_str));
    }

    let mut counts: HashMap<String, usize> = HashMap::new();
    for folder in &available {
        let key = root_basename(folder).to_lowercase();
        *counts.entry(key).or_insert(0) += 1;
    }

    Ok(available
        .into_iter()
        .map(|folder| {
            let name = root_basename(&folder);
            let duplicate = counts.get(&name.to_lowercase()).copied().unwrap_or(0) > 1;
            let hint = if duplicate {
                root_parent_segment(&folder)
            } else {
                None
            };
            let label = match &hint {
                Some(h) => format!("{h}/{name}"),
                None => name.clone(),
            };
            let is_primary = same_workspace_root(&folder, &owner.path);
            WorkspaceRootEntry {
                path: folder,
                name,
                hint,
                label,
                is_primary,
            }
        })
        .collect())
}

/// Validates and resolves an optional `root` field against the caller's authorized scope.
///
/// Worktree sessions reject any `root` other than the worktree path itself.
/// Main projects allow only exact matches to available roots listed in `projects.json`.
pub(super) fn resolve_target_root(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    raw_root: Option<&Value>,
) -> Result<PathBuf, &'static str> {
    let Some(raw) = raw_root else {
        return Ok(workspace_root.to_path_buf());
    };
    if raw.is_null() {
        return Ok(workspace_root.to_path_buf());
    }
    let root_str = raw.as_str().ok_or("invalid_request")?;
    if root_str.is_empty()
        || root_str.len() > MAX_ROOT_LEN
        || root_str.contains('\0')
        || root_str.chars().any(char::is_control)
    {
        return Err("invalid_request");
    }
    if root_str.starts_with("kettu-host:") {
        return Err("operation_restricted");
    }
    if root_str == project_str {
        return Ok(workspace_root.to_path_buf());
    }

    let base_str = base.to_str().ok_or("operation_restricted")?;
    let ws_str = workspace_root.to_str().ok_or("operation_restricted")?;
    // A worktree session can never pivot to the main project or its secondary folders.
    if !same_workspace_root(base_str, ws_str) {
        return Err("operation_restricted");
    }

    let Some(profile) = profile else {
        // Direct callers without profile context may pass a pre-authorized `workspace_root`
        // that matches `raw_root` directly.
        if same_workspace_root(root_str, ws_str) {
            return Ok(workspace_root.to_path_buf());
        }
        return Err("operation_restricted");
    };

    let roots = resolve_workspace_roots(profile, base, workspace_root, project_str)?;
    if !roots.iter().any(|entry| entry.path == root_str) {
        return Err("operation_restricted");
    }
    let candidate = Path::new(root_str);
    if !is_absolute_root_path(candidate)
        || candidate
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("operation_restricted");
    }
    Ok(candidate.to_path_buf())
}

pub(super) fn handle_roots(
    profile: Option<&Path>,
    base: &Path,
    workspace_root: &Path,
    project_str: &str,
    body: &Map<String, Value>,
) -> Result<Value, &'static str> {
    super::check_optional_fields(body, &[], &[])?;
    let Some(profile) = profile else {
        return Err("operation_restricted");
    };
    let roots = resolve_workspace_roots(profile, base, workspace_root, project_str)?;
    let wire: Vec<Value> = roots.iter().map(WorkspaceRootEntry::to_value).collect();
    Ok(json!({ "roots": wire }))
}

/// Returns the primary project folder path owning `target_root` from `profile/state/projects.json`,
/// or `Ok(None)` when no registered project matches.
pub(super) fn primary_project_path_for(
    profile: &Path,
    target_root: &Path,
) -> Result<Option<PathBuf>, &'static str> {
    let Some(target_str) = target_root.to_str() else {
        return Ok(None);
    };
    let projects = load_stored_projects(profile)?;
    let owner = projects.iter().find(|proj| {
        std::iter::once(proj.path.as_str())
            .chain(proj.folders.iter().map(String::as_str))
            .any(|folder| same_workspace_root(folder, target_str))
    });
    Ok(owner.map(|proj| PathBuf::from(&proj.path)))
}

const BLOCKED_SECRET_SEGMENTS: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".gpg",
    ".aws",
    ".kube",
    ".docker",
    ".azure",
    ".gcloud",
    ".password-store",
    ".1password",
    ".op",
    ".bitwarden",
    ".pki",
    ".git",
];

const BLOCKED_SECRET_CHAINS: &[&[&str]] = &[
    &["library", "keychains"],
    &["library", "security"],
    &["library", "cookies"],
    &[".config", "gcloud"],
    &[".config", "gh"],
    &[".config", "op"],
    &[".config", "1password"],
    &[".config", "sops"],
    &[".config", "aws"],
    &[".local", "share", "keyrings"],
    &["appdata", "roaming", "microsoft", "protect"],
    &["appdata", "roaming", "microsoft", "credentials"],
    &["appdata", "roaming", "microsoft", "crypto"],
    &["appdata", "local", "microsoft", "credentials"],
    &["appdata", "local", "microsoft", "vault"],
];

const WINDOWS_BLOCKED_SYSTEM_ROOT_SEGMENTS: &[&str] = &[
    "windows",
    "system volume information",
    "$recycle.bin",
    "recovery",
    "boot",
    "efi",
];

const WINDOWS_BLOCKED_EXACT_ROOT_SEGMENTS: &[&str] = &[
    "users",
    "programdata",
    "program files",
    "program files (x86)",
];

const POSIX_BLOCKED_EXACT_ROOTS: &[&str] = &[
    "/usr",
    "/var",
    "/opt",
    "/home",
    "/users",
    "/applications",
    "/library",
    "/system",
    "/private",
    "/volumes",
    "/tmp",
    "/private/tmp",
];

const POSIX_BLOCKED_SYSTEM_PREFIXES: &[&str] = &[
    "/etc",
    "/private/etc",
    "/bin",
    "/sbin",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/libexec",
    "/lib",
    "/lib64",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/root",
    "/var/root",
    "/private/var/root",
    "/var/db",
    "/private/var/db",
    "/system",
];

fn is_blocked_env_segment(seg: &str) -> bool {
    let Some(rest) = seg.strip_prefix(".env") else {
        return false;
    };
    rest.is_empty() || rest.eq_ignore_ascii_case("rc") || rest.starts_with(['.', '_', '-'])
}

fn normalize_extra_segments<'a>(parts: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut stack: Vec<String> = Vec::new();
    for seg in parts {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            stack.pop();
        } else {
            stack.push(seg.to_owned());
        }
    }
    stack
}

fn path_overlaps_or_contains(a: &str, b: &str, is_windows: bool) -> bool {
    same_workspace_root(a, b)
        || super::outside::is_strictly_inside_abs(a, b, is_windows)
        || super::outside::is_strictly_inside_abs(b, a, is_windows)
}

/// Validates whether a canonical outside folder is safe to attach to a project,
/// mirroring `checkBotExtraFolderSafety` in `src/shared/bots.ts`.
pub(super) fn is_safe_extra_folder(
    folder_path: &str,
    profile: Option<&Path>,
    home_dir: Option<&str>,
) -> bool {
    let trimmed = folder_path.trim();
    if trimmed.is_empty() || trimmed.contains(['\0', '\r', '\n']) {
        return false;
    }
    let is_windows = cfg!(windows);
    let cleaned = if is_windows {
        super::strip_windows_prefix(trimmed)
    } else {
        trimmed.to_owned()
    };

    let (is_drive, segments) = if is_windows {
        let norm_sep = cleaned.replace('/', "\\");
        if let Some(rest) = norm_sep.strip_prefix(r"\\") {
            let parts: Vec<&str> = rest.split('\\').filter(|s| !s.is_empty()).collect();
            if parts.len() < 3 {
                return false;
            }
            let segs = normalize_extra_segments(parts[2..].iter().copied());
            if segs.is_empty() {
                return false;
            }
            (false, segs)
        } else if super::outside::has_ascii_drive_prefix(&norm_sep) {
            let segs = normalize_extra_segments(norm_sep[3..].split('\\'));
            if segs.is_empty() {
                return false;
            }
            (true, segs)
        } else {
            return false;
        }
    } else if cleaned.starts_with('/') {
        let segs = normalize_extra_segments(cleaned[1..].split('/'));
        if segs.is_empty() {
            return false;
        }
        (false, segs)
    } else {
        return false;
    };

    let lower: Vec<String> = segments
        .iter()
        .map(|s| {
            let s = if is_windows {
                s.trim_end_matches(['.', ' '])
            } else {
                s.as_str()
            };
            s.to_ascii_lowercase()
        })
        .collect();

    if lower.iter().any(|s| s == ".kettu") {
        return false;
    }
    if let Some(prof) = profile {
        let prof_display = fs::canonicalize(prof)
            .map(|p| super::outside::canonical_display(&p))
            .unwrap_or_else(|_| super::outside::canonical_display(prof));
        if path_overlaps_or_contains(&cleaned, &prof_display, is_windows) {
            return false;
        }
    }
    for seg in &lower {
        if BLOCKED_SECRET_SEGMENTS.contains(&seg.as_str()) || is_blocked_env_segment(seg) {
            return false;
        }
    }
    for chain in BLOCKED_SECRET_CHAINS {
        if lower.len() >= chain.len()
            && lower
                .windows(chain.len())
                .any(|w| w.iter().map(String::as_str).eq(chain.iter().copied()))
        {
            return false;
        }
    }

    if is_windows {
        if is_drive {
            let first = lower[0].as_str();
            if WINDOWS_BLOCKED_SYSTEM_ROOT_SEGMENTS.contains(&first) {
                return false;
            }
            if lower.len() == 1 && WINDOWS_BLOCKED_EXACT_ROOT_SEGMENTS.contains(&first) {
                return false;
            }
            if lower.len() == 2 && first == "users" {
                return false;
            }
        }
    } else {
        let lower_posix = format!("/{}", lower.join("/"));
        if POSIX_BLOCKED_EXACT_ROOTS.contains(&lower_posix.as_str()) {
            return false;
        }
        for prefix in POSIX_BLOCKED_SYSTEM_PREFIXES {
            if lower_posix == *prefix
                || lower_posix
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.starts_with('/'))
            {
                return false;
            }
        }
        if lower.len() == 2 && (lower[0] == "users" || lower[0] == "home") {
            return false;
        }
    }

    if let Some(home) = home_dir {
        let home_display = fs::canonicalize(Path::new(home))
            .map(|p| super::outside::canonical_display(&p))
            .unwrap_or_else(|_| {
                if is_windows {
                    super::strip_windows_prefix(home)
                } else {
                    home.to_owned()
                }
            });
        if same_workspace_root(&cleaned, &home_display) {
            return false;
        }
    }

    true
}

/// Evaluates whether an outside symlink target folder can be added to the project owning
/// `target_root`, mirroring `Projects.linkFolderAdd` + `host.ts::linkTarget`.
pub(super) fn link_folder_add(
    profile: Option<&Path>,
    target_root: &Path,
    canonical_target: &str,
) -> Result<Value, &'static str> {
    let Some(profile) = profile else {
        return Ok(json!({ "state": "no-project" }));
    };
    let Some(root_str) = target_root.to_str() else {
        return Ok(json!({ "state": "no-project" }));
    };
    let projects = load_stored_projects(profile)?;
    let owner = projects.iter().find(|proj| {
        std::iter::once(proj.path.as_str())
            .chain(proj.folders.iter().map(String::as_str))
            .any(|folder| same_workspace_root(folder, root_str))
    });
    let Some(owner) = owner else {
        return Ok(json!({ "state": "no-project" }));
    };
    for folder in
        std::iter::once(owner.path.as_str()).chain(owner.folders.iter().map(String::as_str))
    {
        let folder_canon = fs::canonicalize(Path::new(folder))
            .map(|p| super::outside::canonical_display(&p))
            .unwrap_or_else(|_| folder.to_owned());
        if same_workspace_root(canonical_target, folder)
            || same_workspace_root(canonical_target, &folder_canon)
            || super::outside::is_strictly_inside_abs(canonical_target, folder, cfg!(windows))
            || super::outside::is_strictly_inside_abs(
                canonical_target,
                &folder_canon,
                cfg!(windows),
            )
        {
            return Ok(json!({ "state": "added", "within": folder }));
        }
    }
    let home = super::outside::os_home_dir();
    if !is_safe_extra_folder(canonical_target, Some(profile), home.as_deref()) {
        return Ok(json!({ "state": "restricted" }));
    }
    Ok(json!({ "state": "ok" }))
}
