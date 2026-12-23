//! Pure multi-root project edit model and collapsed folder status projection.
//!
//! Aligns with upstream `features/sidebar/edit-project-model.ts` and
//! `features/sidebar/folder-status.ts`:
//! - Normalizes and validates additional source folders (`addedFolders`) across POSIX and
//!   Windows paths (case-insensitive drive/UNC comparison, duplicate and cross-project
//!   ownership rejection).
//! - Manages discovered repository exclusion (`ignoreRepositories`), `.code-workspace`
//!   suggested external folders, and minimal `projects.update` patch diffing.
//! - Computes project folder health badges (missing primary / missing added / multi-folder
//!   counts) and upstream-priority collapsed folder status summaries.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    host::live::projects::{
        Project, ProjectRepository, SuggestedFolder, compare_path_key, is_windows_path,
        same_project_path,
    },
    ui::Theme,
    worktrees_live::icons::ProjectIcon,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FolderValidationError {
    Empty,
    NotAbsolute,
    Duplicate,
    OtherProject { name: String },
}

impl FolderValidationError {
    pub(crate) fn message(&self, t: Theme) -> String {
        match self {
            Self::Empty => t
                .tr("Enter a folder path.", "请输入文件夹路径。")
                .to_owned(),
            Self::NotAbsolute => t
                .tr("Enter an absolute folder path.", "请输入文件夹的绝对路径。")
                .to_owned(),
            Self::Duplicate => t
                .tr(
                    "This folder is already part of this project.",
                    "该文件夹已属于此项目。",
                )
                .to_owned(),
            Self::OtherProject { name } => {
                if t.zh {
                    format!("该文件夹已属于项目「{name}」。")
                } else {
                    format!("This folder already belongs to “{name}”.")
                }
            }
        }
    }
}

/// Normalizes trailing separators so `/a/b/` and `/a/b` compare as the same folder.
pub(crate) fn normalize_folder_input(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return trimmed.to_owned();
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() <= 3
        && bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2] == b'/' || bytes[2] == b'\\')
    {
        return trimmed.to_owned();
    }
    trimmed.trim_end_matches(['/', '\\']).to_owned()
}

/// Whether a path is absolute on POSIX (`/foo`) or Windows (`C:\foo`, `\\host\share`).
pub(crate) fn is_absolute_folder_path(value: &str) -> bool {
    if value.is_empty() || value.chars().any(char::is_control) {
        return false;
    }
    if value.starts_with('/') {
        return true;
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    bytes.len() >= 3
        && (bytes[0] == b'\\' || bytes[0] == b'/')
        && (bytes[1] == b'\\' || bytes[1] == b'/')
        && bytes[2] != b'\\'
        && bytes[2] != b'/'
}

/// Extracts the display basename of a POSIX or Windows path.
pub(crate) fn path_basename(raw: &str) -> &str {
    let trimmed = raw.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return raw;
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => {
            let tail = &trimmed[idx + 1..];
            if tail.is_empty() { trimmed } else { tail }
        }
        None => trimmed,
    }
}

/// Shortens long paths for compact mono subtitles while keeping the trailing segments visible.
pub(crate) fn compact_display_path(raw: &str) -> String {
    let normalized = raw.trim();
    let sep = if normalized.contains('\\') { '\\' } else { '/' };
    let parts: Vec<&str> = normalized
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() <= 3 {
        return normalized.to_owned();
    }
    let tail = &parts[parts.len() - 3..];
    format!("…{sep}{}", tail.join(&sep.to_string()))
}

/// Normalizes a relative path stored in `ignoreRepositories`: `/` separators, no leading `./`
/// or trailing `/`, and `None` for empty, absolute, or escaping paths.
pub(crate) fn normalize_relative_repo_path(value: &str) -> Option<String> {
    if value.contains('\0') || value.chars().any(char::is_control) {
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
        return None;
    }
    Some(segments.join("/"))
}

fn ignore_compare_key(relative_path: &str, project_path: &str) -> String {
    if is_windows_path(project_path) {
        relative_path.to_ascii_lowercase()
    } else {
        relative_path.to_owned()
    }
}

/// Computes the `/`-separated path of a discovered repository relative to `project_path`.
pub(crate) fn relative_repo_path(project_path: &str, repo_path: &str) -> Option<String> {
    if same_project_path(project_path, repo_path) {
        return None;
    }
    let raw_project = project_path.replace('\\', "/");
    let raw_project = raw_project.trim_end_matches('/');
    let raw_repo = repo_path.replace('\\', "/");
    let raw_repo = raw_repo.trim_end_matches('/');
    let windows = is_windows_path(project_path);
    let prefix_matches = if windows {
        raw_repo
            .to_ascii_lowercase()
            .starts_with(&format!("{}/", raw_project.to_ascii_lowercase()))
    } else {
        raw_repo.starts_with(&format!("{raw_project}/"))
    };
    if !prefix_matches {
        return None;
    }
    let rest = &raw_repo[raw_project.len()..];
    normalize_relative_repo_path(rest.trim_start_matches('/'))
}

/// Adds `relative_path` to `ignored`, normalizing and deduplicating while keeping order.
pub(crate) fn ignore_repository_path(
    ignored: &[String],
    relative_path: &str,
    project_path: &str,
) -> Vec<String> {
    let Some(normalized) = normalize_relative_repo_path(relative_path) else {
        return ignored.to_vec();
    };
    let key = ignore_compare_key(&normalized, project_path);
    if ignored
        .iter()
        .any(|entry| ignore_compare_key(entry, project_path) == key)
    {
        return ignored.to_vec();
    }
    let mut out = ignored.to_vec();
    out.push(normalized);
    out
}

/// Removes `relative_path` from `ignored` so the repository is rediscovered on save.
pub(crate) fn restore_repository_path(
    ignored: &[String],
    relative_path: &str,
    project_path: &str,
) -> Vec<String> {
    let Some(normalized) = normalize_relative_repo_path(relative_path) else {
        return ignored.to_vec();
    };
    let key = ignore_compare_key(&normalized, project_path);
    ignored
        .iter()
        .filter(|entry| ignore_compare_key(entry, project_path) != key)
        .cloned()
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscoveredRepoItem {
    pub repo: ProjectRepository,
    pub relative_path: String,
}

/// Discovered child repositories that are not currently queued for exclusion in `ignored`.
pub(crate) fn visible_discovered_repositories(
    project_path: &str,
    repositories: &[ProjectRepository],
    ignored: &[String],
) -> Vec<DiscoveredRepoItem> {
    let excluded: HashSet<String> = ignored
        .iter()
        .map(|entry| ignore_compare_key(entry, project_path))
        .collect();
    let mut items = Vec::new();
    for repo in repositories {
        if repo.source != "discovered" {
            continue;
        }
        let Some(rel) = relative_repo_path(project_path, &repo.path) else {
            continue;
        };
        if excluded.contains(&ignore_compare_key(&rel, project_path)) {
            continue;
        }
        items.push(DiscoveredRepoItem {
            repo: repo.clone(),
            relative_path: rel,
        });
    }
    items
}

/// Suggested external folders from `.code-workspace` files that are not yet in
/// `current_folders` and do not already belong to another registered project.
pub(crate) fn available_suggested_folders(
    project_path: &str,
    suggested: &[SuggestedFolder],
    current_folders: &[String],
    all_projects: &[Project],
) -> Vec<SuggestedFolder> {
    if suggested.is_empty() {
        return Vec::new();
    }
    let current_keys: HashSet<String> = current_folders
        .iter()
        .map(|f| compare_path_key(f))
        .collect();
    let mut other_keys = HashSet::new();
    for other in all_projects {
        if same_project_path(&other.path, project_path) {
            continue;
        }
        for folder in other.all_folders() {
            other_keys.insert(compare_path_key(folder));
        }
    }
    let mut seen = HashSet::new();
    suggested
        .iter()
        .filter(|item| {
            let key = compare_path_key(&item.path);
            !current_keys.contains(&key) && !other_keys.contains(&key) && seen.insert(key)
        })
        .cloned()
        .collect()
}

/// Validates a candidate source folder being added to `project_path` in the Edit project dialog.
pub(crate) fn validate_additional_folder(
    raw_input: &str,
    project_path: &str,
    current_folders: &[String],
    all_projects: &[Project],
) -> Result<String, FolderValidationError> {
    let normalized = normalize_folder_input(raw_input);
    if normalized.is_empty() {
        return Err(FolderValidationError::Empty);
    }
    if !is_absolute_folder_path(&normalized) {
        return Err(FolderValidationError::NotAbsolute);
    }
    let target_key = compare_path_key(&normalized);
    if current_folders
        .iter()
        .any(|existing| compare_path_key(existing) == target_key)
    {
        return Err(FolderValidationError::Duplicate);
    }
    for other in all_projects {
        if same_project_path(&other.path, project_path) {
            continue;
        }
        if other
            .all_folders()
            .into_iter()
            .any(|folder| compare_path_key(folder) == target_key)
        {
            return Err(FolderValidationError::OtherProject {
                name: other.name.clone(),
            });
        }
    }
    Ok(normalized)
}

/// Removes a secondary folder from `folders`, refusing to remove the primary folder or last entry.
pub(crate) fn remove_secondary_folder(
    folders: &[String],
    primary_path: &str,
    target: &str,
) -> Vec<String> {
    if folders.len() <= 1 || same_project_path(target, primary_path) {
        return folders.to_vec();
    }
    folders
        .iter()
        .filter(|folder| !same_project_path(folder, target))
        .cloned()
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectEditBaseline {
    #[allow(dead_code)]
    pub path: String,
    pub name: String,
    pub folders: Vec<String>,
    pub icon: Option<ProjectIcon>,
    pub ignore_repositories: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectUpdatePatch {
    pub name: Option<Option<String>>,
    pub folders: Option<Vec<String>>,
    pub icon: Option<Option<ProjectIcon>>,
    pub ignore_repositories: Option<Vec<String>>,
}

impl ProjectUpdatePatch {
    pub(crate) fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.folders.is_none()
            && self.icon.is_none()
            && self.ignore_repositories.is_none()
    }

    pub(crate) fn into_wire_payload(self, handle: &str) -> Value {
        let mut obj = Map::new();
        obj.insert("action".into(), json!("update"));
        obj.insert("handle".into(), json!(handle));
        if let Some(name) = self.name {
            obj.insert("name".into(), name.map_or(Value::Null, Value::String));
        }
        if let Some(folders) = self.folders {
            obj.insert("folders".into(), json!(folders));
        }
        if let Some(icon) = self.icon {
            obj.insert("icon".into(), icon.map_or(Value::Null, |v| json!(v)));
        }
        if let Some(ignore) = self.ignore_repositories {
            obj.insert("ignoreRepositories".into(), json!(ignore));
        }
        Value::Object(obj)
    }
}

/// Builds the minimal `projects.update` patch from the Edit project dialog draft state,
/// matching upstream `buildProjectUpdatePatch`: only changed fields are sent.
pub(crate) fn build_project_update_patch(
    opened: &ProjectEditBaseline,
    draft_name: &str,
    draft_folders: &[String],
    draft_icon: &Option<ProjectIcon>,
    draft_ignored: &[String],
) -> ProjectUpdatePatch {
    let trimmed = draft_name.trim();
    let name = if trimmed != opened.name {
        Some((!trimmed.is_empty()).then(|| trimmed.to_owned()))
    } else {
        None
    };
    let folders = if draft_folders != opened.folders.as_slice() {
        Some(draft_folders.to_vec())
    } else {
        None
    };
    let icon = if *draft_icon != opened.icon {
        Some(draft_icon.clone())
    } else {
        None
    };
    let ignore_repositories = if draft_ignored != opened.ignore_repositories.as_slice() {
        Some(draft_ignored.to_vec())
    } else {
        None
    };
    ProjectUpdatePatch {
        name,
        folders,
        icon,
        ignore_repositories,
    }
}

// ---------------------------------------------------------------------------
// Upstream `folder-status.ts` + Multi-root Project Folder Health projection
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectFolderHealth {
    pub primary_missing: bool,
    pub added_count: usize,
    pub missing_added_count: usize,
}

impl ProjectFolderHealth {
    pub(crate) fn from_project(project: &Project) -> Self {
        Self {
            primary_missing: project.missing,
            added_count: project.added_folders().len(),
            missing_added_count: project.missing_added_folder_count(),
        }
    }

    pub(crate) fn any_missing(self) -> bool {
        self.primary_missing || self.missing_added_count > 0
    }

    pub(crate) fn badge_label(self, t: Theme) -> Option<String> {
        if self.primary_missing {
            return Some(t.tr("Missing", "目录不存在").to_owned());
        }
        if self.missing_added_count > 0 {
            return Some(if t.zh {
                format!("{} 个目录缺失", self.missing_added_count)
            } else if self.missing_added_count == 1 {
                "1 missing".to_owned()
            } else {
                format!("{} missing", self.missing_added_count)
            });
        }
        if self.added_count > 0 {
            return Some(format!("+{}", self.added_count));
        }
        None
    }

    #[allow(dead_code)]
    pub(crate) fn tooltip_label(self, t: Theme) -> Option<String> {
        if self.primary_missing && self.missing_added_count > 0 {
            let total_missing = 1 + self.missing_added_count;
            return Some(if t.zh {
                format!(
                    "主目录及 {} 个附加目录不存在（共 {} 个缺失）",
                    self.missing_added_count, total_missing
                )
            } else {
                format!("{total_missing} project folders are missing on disk")
            });
        }
        if self.primary_missing {
            return Some(
                t.tr(
                    "Project folder not found on disk",
                    "磁盘上找不到该项目主目录",
                )
                .to_owned(),
            );
        }
        if self.missing_added_count > 0 {
            return Some(if t.zh {
                format!(
                    "此项目包含 {} 个附加目录，其中 {} 个不存在",
                    self.added_count, self.missing_added_count
                )
            } else if self.missing_added_count == 1 {
                format!("1 of {} added folders is missing on disk", self.added_count)
            } else {
                format!(
                    "{} of {} added folders are missing on disk",
                    self.missing_added_count, self.added_count
                )
            });
        }
        if self.added_count > 0 {
            let total = 1 + self.added_count;
            return Some(if t.zh {
                format!("多目录项目：共 {total} 个源目录")
            } else {
                format!("Multi-folder project: {total} source folders")
            });
        }
        None
    }
}

/// Priority-ordered collapsed folder indicator kind matching upstream `COLLAPSED_FOLDER_PRIORITY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum FolderIndicatorKind {
    Waiting,
    Failed,
    Running,
    Interrupted,
    Background,
    Starting,
    Unread,
}

#[allow(dead_code)]
pub(crate) const COLLAPSED_FOLDER_PRIORITY: [FolderIndicatorKind; 7] = [
    FolderIndicatorKind::Waiting,
    FolderIndicatorKind::Failed,
    FolderIndicatorKind::Running,
    FolderIndicatorKind::Interrupted,
    FolderIndicatorKind::Background,
    FolderIndicatorKind::Starting,
    FolderIndicatorKind::Unread,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct FolderStatusCounts {
    pub waiting: usize,
    pub failed: usize,
    pub running: usize,
    pub interrupted: usize,
    pub background: usize,
    pub starting: usize,
    pub unread: usize,
}

#[allow(dead_code)]
impl FolderStatusCounts {
    pub(crate) fn is_empty(self) -> bool {
        self.waiting == 0
            && self.failed == 0
            && self.running == 0
            && self.interrupted == 0
            && self.background == 0
            && self.starting == 0
            && self.unread == 0
    }

    pub(crate) fn count_of(self, kind: FolderIndicatorKind) -> usize {
        match kind {
            FolderIndicatorKind::Waiting => self.waiting,
            FolderIndicatorKind::Failed => self.failed,
            FolderIndicatorKind::Running => self.running,
            FolderIndicatorKind::Interrupted => self.interrupted,
            FolderIndicatorKind::Background => self.background,
            FolderIndicatorKind::Starting => self.starting,
            FolderIndicatorKind::Unread => self.unread,
        }
    }

    pub(crate) fn highest_kind(self) -> Option<FolderIndicatorKind> {
        COLLAPSED_FOLDER_PRIORITY
            .into_iter()
            .find(|&kind| self.count_of(kind) > 0)
    }
}

/// Concise localized summary for collapsed folder tooltip & aria-label, ordered by upstream
/// `COLLAPSED_FOLDER_PRIORITY` (`waiting > failed > running > interrupted > background > starting > unread`).
#[allow(dead_code)]
pub(crate) fn folder_status_text(counts: FolderStatusCounts, t: Theme) -> String {
    let mut parts = Vec::new();
    for kind in COLLAPSED_FOLDER_PRIORITY {
        let count = counts.count_of(kind);
        if count == 0 {
            continue;
        }
        let primary = parts.is_empty();
        let text = match (kind, t.zh, primary) {
            (FolderIndicatorKind::Waiting, true, _) => format!("{count} 个待审批"),
            (FolderIndicatorKind::Waiting, false, true) => {
                if count == 1 {
                    "1 waiting for approval".to_owned()
                } else {
                    format!("{count} waiting for approval")
                }
            }
            (FolderIndicatorKind::Waiting, false, false) => format!("{count} waiting"),

            (FolderIndicatorKind::Failed, true, _) => format!("{count} 个失败"),
            (FolderIndicatorKind::Failed, false, _) => format!("{count} failed"),

            (FolderIndicatorKind::Running, true, _) => format!("{count} 个运行中"),
            (FolderIndicatorKind::Running, false, _) => format!("{count} running"),

            (FolderIndicatorKind::Interrupted, true, _) => format!("{count} 个已中断"),
            (FolderIndicatorKind::Interrupted, false, _) => format!("{count} interrupted"),

            (FolderIndicatorKind::Background, true, _) => format!("{count} 个后台任务"),
            (FolderIndicatorKind::Background, false, true) => {
                if count == 1 {
                    "1 running in background".to_owned()
                } else {
                    format!("{count} running in background")
                }
            }
            (FolderIndicatorKind::Background, false, false) => format!("{count} background"),

            (FolderIndicatorKind::Starting, true, _) => format!("{count} 个启动中"),
            (FolderIndicatorKind::Starting, false, _) => format!("{count} starting"),

            (FolderIndicatorKind::Unread, true, _) => format!("{count} 个未读"),
            (FolderIndicatorKind::Unread, false, _) => format!("{count} unread"),
        };
        parts.push(text);
    }
    let sep = if t.zh { "，" } else { ", " };
    parts.join(sep)
}

/// Short label for the primary config file declaring a project MCP server.
pub(crate) fn declared_source_file_label(files: &[String]) -> String {
    let Some(first) = files.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
        return ".mcp.json".to_owned();
    };
    let normalized = first.replace('\\', "/");
    normalized
        .strip_prefix("./")
        .unwrap_or(&normalized)
        .to_owned()
}

/// Wire model for a Kettu-managed MCP server entry returned by `projects` service `mcp` / `toggleMcp`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireManagedMcpServer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    pub active: bool,
    pub scope: String,
    pub can_toggle: bool,
    #[serde(default)]
    pub plugin_disabled: bool,
}

/// Wire model for a project-declared `.mcp.json` entry returned by `projects` service `mcp`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireDeclaredMcpServer {
    pub name: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub file_path: String,
    pub consent: String,
}

/// Wire model for `projects.mcp` overview.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireProjectMcpOverview {
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub declared: Vec<WireDeclaredMcpServer>,
    #[serde(default)]
    pub consent_status: Option<String>,
    #[serde(default)]
    pub unsupported: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_project(raw: Value) -> Project {
        serde_json::from_value(raw).expect("valid test project")
    }

    fn test_theme(zh: bool) -> Theme {
        Theme {
            dark: false,
            zh,
            ui: 13.,
            prose: 14.,
            reduce_motion: false,
            reduce_transparency: false,
        }
    }

    #[test]
    fn folder_validation_handles_posix_windows_duplicates_and_other_projects() {
        let alpha = test_project(json!({
            "path": "/work/alpha",
            "name": "Alpha",
            "missing": false,
            "folders": ["/work/alpha", "/work/shared"]
        }));
        let beta = test_project(json!({
            "path": "/work/beta",
            "name": "Beta",
            "missing": false,
            "folders": ["/work/beta", "/work/other-extra"]
        }));
        let all = vec![alpha, beta];
        let current = vec!["/work/alpha".into(), "/work/shared".into()];

        assert_eq!(
            validate_additional_folder("   ", "/work/alpha", &current, &all),
            Err(FolderValidationError::Empty)
        );
        assert_eq!(
            validate_additional_folder("relative/path", "/work/alpha", &current, &all),
            Err(FolderValidationError::NotAbsolute)
        );
        assert_eq!(
            validate_additional_folder("/work/shared/", "/work/alpha", &current, &all),
            Err(FolderValidationError::Duplicate)
        );
        assert_eq!(
            validate_additional_folder("/work/other-extra/", "/work/alpha", &current, &all),
            Err(FolderValidationError::OtherProject {
                name: "Beta".into()
            })
        );
        assert_eq!(
            validate_additional_folder("/work/new-lib/", "/work/alpha", &current, &all),
            Ok("/work/new-lib".into())
        );

        // Windows case-insensitive duplicate & drive root normalization
        let win_current = vec![r"E:\Code\Alpha".into()];
        assert_eq!(
            validate_additional_folder(r"e:/code/alpha/", r"E:\Code\Alpha", &win_current, &[]),
            Err(FolderValidationError::Duplicate)
        );
        assert_eq!(
            validate_additional_folder(r"D:\Workspace\Lib\", r"E:\Code\Alpha", &win_current, &[]),
            Ok(r"D:\Workspace\Lib".into())
        );
    }

    #[test]
    fn remove_secondary_folder_keeps_primary_and_last_entry() {
        let folders = vec!["/a".into(), "/b".into(), "/c".into()];
        assert_eq!(remove_secondary_folder(&folders, "/a", "/a"), folders);
        assert_eq!(
            remove_secondary_folder(&folders, "/a", "/b"),
            vec!["/a".to_owned(), "/c".to_owned()]
        );
        let single = vec!["/a".into()];
        assert_eq!(remove_secondary_folder(&single, "/a", "/a"), single);
    }

    #[test]
    fn discovered_repos_and_ignore_restore_round_trip() {
        let repos = vec![
            ProjectRepository {
                path: "/work/app".into(),
                name: "app".into(),
                source: "root".into(),
                git: true,
                missing: false,
            },
            ProjectRepository {
                path: "/work/app/packages/api".into(),
                name: "api".into(),
                source: "discovered".into(),
                git: true,
                missing: false,
            },
            ProjectRepository {
                path: "/work/app/packages/web".into(),
                name: "web".into(),
                source: "discovered".into(),
                git: true,
                missing: false,
            },
        ];
        let initial = visible_discovered_repositories("/work/app", &repos, &[]);
        assert_eq!(initial.len(), 2);
        assert_eq!(initial[0].relative_path, "packages/api");

        let ignored = ignore_repository_path(&[], "./packages\\api/", "/work/app");
        assert_eq!(ignored, vec!["packages/api".to_owned()]);
        let after_ignore = visible_discovered_repositories("/work/app", &repos, &ignored);
        assert_eq!(after_ignore.len(), 1);
        assert_eq!(after_ignore[0].relative_path, "packages/web");

        let restored = restore_repository_path(&ignored, "packages/api", "/work/app");
        assert!(restored.is_empty());
    }

    #[test]
    fn suggested_folders_exclude_current_and_other_projects() {
        let beta = test_project(json!({
            "path": "/work/beta",
            "name": "Beta",
            "missing": false
        }));
        let suggested = vec![
            SuggestedFolder {
                path: "/work/alpha".into(),
                name: "alpha".into(),
            },
            SuggestedFolder {
                path: "/work/beta".into(),
                name: "beta".into(),
            },
            SuggestedFolder {
                path: "/work/shared".into(),
                name: "shared".into(),
            },
            SuggestedFolder {
                path: "/work/shared/".into(),
                name: "shared-dup".into(),
            },
        ];
        let out = available_suggested_folders(
            "/work/alpha",
            &suggested,
            &["/work/alpha".into()],
            &[beta],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].path, "/work/shared");
    }

    #[test]
    fn build_project_update_patch_emits_only_changed_fields() {
        let baseline = ProjectEditBaseline {
            path: "/work/alpha".into(),
            name: "Alpha".into(),
            folders: vec!["/work/alpha".into()],
            icon: None,
            ignore_repositories: vec![],
        };
        let noop =
            build_project_update_patch(&baseline, "  Alpha ", &["/work/alpha".into()], &None, &[]);
        assert!(noop.is_empty());

        let changed = build_project_update_patch(
            &baseline,
            "",
            &["/work/alpha".into(), "/work/extra".into()],
            &Some(ProjectIcon::Emoji {
                value: "🚀".into()
            }),
            &["packages/api".into()],
        );
        assert!(!changed.is_empty());
        assert_eq!(changed.name, Some(None));
        assert_eq!(
            changed.folders,
            Some(vec!["/work/alpha".into(), "/work/extra".into()])
        );
        let wire = changed.into_wire_payload("h-1");
        assert_eq!(wire["action"], "update");
        assert_eq!(wire["handle"], "h-1");
        assert!(wire["name"].is_null());
        assert_eq!(wire["folders"], json!(["/work/alpha", "/work/extra"]));
        assert_eq!(wire["ignoreRepositories"], json!(["packages/api"]));
    }

    #[test]
    fn folder_health_and_collapsed_status_follow_upstream_priority() {
        let multi = test_project(json!({
            "path": "/work/alpha",
            "name": "Alpha",
            "missing": false,
            "folders": ["/work/alpha", "/work/b", "/work/c"],
            "missingFolders": ["/work/c"]
        }));
        let health = ProjectFolderHealth::from_project(&multi);
        assert!(!health.primary_missing);
        assert_eq!(health.added_count, 2);
        assert_eq!(health.missing_added_count, 1);
        assert!(health.any_missing());
        assert_eq!(
            health.badge_label(test_theme(false)).as_deref(),
            Some("1 missing")
        );
        assert_eq!(
            health.badge_label(test_theme(true)).as_deref(),
            Some("1 个目录缺失")
        );

        let counts = FolderStatusCounts {
            waiting: 1,
            failed: 2,
            running: 3,
            interrupted: 0,
            background: 1,
            starting: 0,
            unread: 4,
        };
        assert_eq!(counts.highest_kind(), Some(FolderIndicatorKind::Waiting));
        assert_eq!(
            folder_status_text(counts, test_theme(false)),
            "1 waiting for approval, 2 failed, 3 running, 1 background, 4 unread"
        );
        assert_eq!(
            folder_status_text(counts, test_theme(true)),
            "1 个待审批，2 个失败，3 个运行中，1 个后台任务，4 个未读"
        );
    }
}
