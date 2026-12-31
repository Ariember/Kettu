//! Native desktop multi-repository discovery, persistence, handle mapping,
//! and authorization for `repositories`, `rescanRepositories`,
//! `deepScanRepositories`, and `addRepository`.

mod paths;
mod scan;
mod state;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::desktop::files::redact_log_text;

use paths::{
    HOST_IS_WINDOWS, canonicalize_clean, dirname_for_platform, folder_name,
    has_clean_absolute_path, is_absolute_for_platform, is_existing_dir, is_inside,
    join_relative_segments, normalize_repository_path, path_key, path_to_clean_str, relative_key,
    relative_path_between, relative_subrepo_location, repo_path_key, resolve_path, same_repo_path,
    utf16_len,
};
use scan::{
    RepoSource, RepoSummary, RepoTarget, deep_discover, discover_shallow, git_entry,
    is_in_repository, read_summary, resolve_remembered, sanitize_github_repo,
    summary_from_root_status,
};
use state::{
    MAX_REMEMBERED_REPOSITORIES, ProjectRecord, find_project, find_task_worktree, load_projects,
};

const INVALID_REQUEST: &str = "invalid_request";
const OPERATION_RESTRICTED: &str = "operation_restricted";
const REQUEST_FAILED: &str = "request_failed";

const MAX_REPOSITORIES: usize = 128;
const REPOSITORY_BUDGET: isize = 256 * 1024;
const MAX_REPOSITORY_PATH_U16: usize = 4_096;
const MAX_SCAN_ID_LEN: usize = 80;
const MAX_SAFE_NAME_CHARS: usize = 120;

trait ProjectUpdater {
    fn update(
        &mut self,
        edit: impl FnOnce(&mut Value) -> Result<(), &'static str>,
    ) -> Result<(), &'static str>;
}

struct LiveProjectUpdater<'a> {
    profile: &'a Path,
    base: &'a Path,
}

impl ProjectUpdater for LiveProjectUpdater<'_> {
    fn update(
        &mut self,
        edit: impl FnOnce(&mut Value) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        super::preferences::update_project(self.profile, self.base, edit)
    }
}

#[derive(Debug, Clone)]
struct RepoHandleEntry {
    root: String,
    source: RepoSource,
}

#[derive(Default)]
pub(super) struct Repositories {
    workspace: Option<String>,
    root_repo_root: Option<String>,
    handles: HashMap<String, RepoHandleEntry>,
    github_repos: Vec<Value>,
}

impl Repositories {
    pub(super) fn handle(
        &mut self,
        profile: &Path,
        base: &Path,
        root: &Path,
        status: &Value,
        data: &Value,
        progress: impl Fn(Value),
    ) -> Result<Value, &'static str> {
        let mut updater = LiveProjectUpdater { profile, base };
        self.handle_with(
            profile,
            base,
            root,
            status,
            data,
            HOST_IS_WINDOWS,
            &super::fields,
            &super::run,
            &super::command::cancelled,
            &mut updater,
            &super::is_oid,
            &super::safe_text,
            &progress,
        )
    }

    pub(super) fn resolve(
        &self,
        profile: &Path,
        base: &Path,
        root: &Path,
        handle: &str,
    ) -> Result<PathBuf, &'static str> {
        self.resolve_with(profile, base, root, handle, HOST_IS_WINDOWS)
    }

    pub(super) fn resume(&self) -> Value {
        self.handles
            .iter()
            .map(|(handle, entry)| json!([handle, entry.root]))
            .collect()
    }

    pub(super) fn github_repos(&self) -> Vec<Value> {
        self.github_repos.clone()
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_with<F, R, C, U, I, S, P>(
        &mut self,
        profile: &Path,
        base: &Path,
        root: &Path,
        status: &Value,
        data: &Value,
        is_windows: bool,
        fields_fn: &F,
        run_git: &R,
        cancelled: &C,
        update_project: &mut U,
        is_oid: &I,
        safe_text: &S,
        progress: &P,
    ) -> Result<Value, &'static str>
    where
        F: Fn(&Value, &[&str], &[&str]) -> Result<(), &'static str>,
        R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
        C: Fn() -> bool,
        U: ProjectUpdater,
        I: Fn(&str) -> bool,
        S: Fn(&str) -> bool,
        P: Fn(Value),
    {
        let action = data
            .get("action")
            .and_then(Value::as_str)
            .ok_or(super::HOST)?;
        match action {
            "repositories" | "rescanRepositories" => fields_fn(data, &[], &[])?,
            "deepScanRepositories" => fields_fn(data, &[], &["scanId"])?,
            "addRepository" => fields_fn(data, &["repositoryPath"], &[])?,
            _ => return Err(super::HOST),
        }

        let root_str = path_to_clean_str(root, is_windows).ok_or(super::HOST)?;
        let base_str = path_to_clean_str(base, is_windows).ok_or(super::HOST)?;
        if !has_clean_absolute_path(&root_str) || !has_clean_absolute_path(&base_str) {
            return Err(super::HOST);
        }

        let root_is_repo = status.get("kind").and_then(Value::as_str) == Some("repo");
        let root_repo_root = derive_root_repo_root(&root_str, status, is_windows);

        match action {
            "repositories" => self.list_repositories(
                profile,
                &base_str,
                &root_str,
                status,
                root_is_repo,
                root_repo_root.as_deref(),
                is_windows,
                true,
                run_git,
                is_oid,
                safe_text,
            ),
            "rescanRepositories" => {
                let record = require_registered_project(profile, &base_str, &root_str, is_windows)?;
                self.list_for_registered_project(
                    &record,
                    &root_str,
                    status,
                    root_is_repo,
                    root_repo_root.as_deref(),
                    is_windows,
                    true,
                    run_git,
                    is_oid,
                    safe_text,
                )
            }
            "deepScanRepositories" => self.deep_scan_repositories(
                profile,
                &base_str,
                &root_str,
                status,
                root_is_repo,
                root_repo_root.as_deref(),
                data,
                is_windows,
                run_git,
                cancelled,
                update_project,
                is_oid,
                safe_text,
                progress,
            ),
            "addRepository" => self.add_repository(
                profile,
                &base_str,
                &root_str,
                status,
                root_is_repo,
                root_repo_root.as_deref(),
                data,
                is_windows,
                run_git,
                update_project,
                is_oid,
                safe_text,
            ),
            _ => Err(super::HOST),
        }
    }

    fn resolve_with(
        &self,
        profile: &Path,
        base: &Path,
        root: &Path,
        handle: &str,
        is_windows: bool,
    ) -> Result<PathBuf, &'static str> {
        if !is_valid_handle(handle) {
            return Err(INVALID_REQUEST);
        }
        let entry = self.handles.get(handle).ok_or(INVALID_REQUEST)?;
        let root_str = path_to_clean_str(root, is_windows).ok_or(super::HOST)?;
        let base_str = path_to_clean_str(base, is_windows).ok_or(super::HOST)?;
        if !has_clean_absolute_path(&root_str) || !has_clean_absolute_path(&base_str) {
            return Err(OPERATION_RESTRICTED);
        }
        if !self
            .workspace
            .as_deref()
            .is_some_and(|w| same_repo_path(w, &root_str))
        {
            return Err(INVALID_REQUEST);
        }
        if !has_clean_absolute_path(&entry.root)
            || same_repo_path(&entry.root, &root_str)
            || self
                .root_repo_root
                .as_deref()
                .is_some_and(|r| same_repo_path(&entry.root, r))
        {
            return Err(OPERATION_RESTRICTED);
        }
        if !is_existing_dir(&entry.root) {
            return Err(OPERATION_RESTRICTED);
        }
        let canonical_entry =
            canonicalize_clean(&entry.root, is_windows).ok_or(OPERATION_RESTRICTED)?;
        if !is_existing_dir(&canonical_entry) {
            return Err(OPERATION_RESTRICTED);
        }

        let projects = load_projects(profile, is_windows)?;
        let same_as_base = same_repo_path(&root_str, &base_str);
        if same_as_base && let Some(record) = find_project(&projects, &root_str, is_windows) {
            if record.archived || !is_existing_dir(&root_str) {
                return Err(OPERATION_RESTRICTED);
            }
            if !is_authorized_in_registered_project(
                record,
                &root_str,
                entry,
                &canonical_entry,
                is_windows,
            ) {
                return Err(OPERATION_RESTRICTED);
            }
            return Ok(PathBuf::from(&entry.root));
        }

        if find_project(&projects, &base_str, is_windows).is_some_and(|p| p.archived)
            || find_project(&projects, &root_str, is_windows).is_some_and(|p| p.archived)
        {
            return Err(OPERATION_RESTRICTED);
        }

        // Worktrees and unregistered workspaces may only access discovered repos strictly
        // inside the current workspace directory (never escaping to base or added folders).
        if entry.source != RepoSource::Discovered
            || relative_subrepo_location(&root_str, &entry.root).is_none()
        {
            return Err(OPERATION_RESTRICTED);
        }
        let canonical_root =
            canonicalize_clean(&root_str, is_windows).ok_or(OPERATION_RESTRICTED)?;
        if !is_inside(&canonical_entry, &canonical_root, is_windows)
            || git_entry(&canonical_entry, is_windows).is_none()
        {
            return Err(OPERATION_RESTRICTED);
        }
        Ok(PathBuf::from(&entry.root))
    }

    #[allow(clippy::too_many_arguments)]
    fn list_repositories<R, I, S>(
        &mut self,
        profile: &Path,
        base_str: &str,
        root_str: &str,
        status: &Value,
        root_is_repo: bool,
        root_repo_root: Option<&str>,
        is_windows: bool,
        allow_host_fallback: bool,
        run_git: &R,
        is_oid: &I,
        safe_text: &S,
    ) -> Result<Value, &'static str>
    where
        R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
        I: Fn(&str) -> bool,
        S: Fn(&str) -> bool,
    {
        let projects = load_projects(profile, is_windows)?;
        let same_as_base = same_repo_path(root_str, base_str);

        if same_as_base && let Some(record) = find_project(&projects, root_str, is_windows) {
            if record.archived || !is_existing_dir(root_str) {
                return Err(OPERATION_RESTRICTED);
            }
            return self.list_for_registered_project(
                record,
                root_str,
                status,
                root_is_repo,
                root_repo_root,
                is_windows,
                allow_host_fallback,
                run_git,
                is_oid,
                safe_text,
            );
        }

        if find_project(&projects, base_str, is_windows).is_some_and(|p| p.archived)
            || find_project(&projects, root_str, is_windows).is_some_and(|p| p.archived)
        {
            return Err(OPERATION_RESTRICTED);
        }

        let targets = if let Some(task_wt) = find_task_worktree(profile, root_str, is_windows)? {
            if !task_wt.owner_project_path.is_empty()
                && find_project(&projects, &task_wt.owner_project_path, is_windows)
                    .is_some_and(|p| p.archived)
            {
                return Err(OPERATION_RESTRICTED);
            }
            collect_worktree_targets(root_str, &task_wt.repositories, is_windows)
        } else {
            collect_unregistered_targets(root_str, root_is_repo, is_windows, run_git)
        };

        let summaries = summarize_targets(
            &targets,
            root_str,
            status,
            is_windows,
            allow_host_fallback,
            run_git,
            is_oid,
            safe_text,
        )?;
        self.project_for_pane(
            root_str,
            root_is_repo,
            root_repo_root,
            None,
            &summaries,
            is_windows,
            safe_text,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn list_for_registered_project<R, I, S>(
        &mut self,
        record: &ProjectRecord,
        root_str: &str,
        status: &Value,
        root_is_repo: bool,
        root_repo_root: Option<&str>,
        is_windows: bool,
        allow_host_fallback: bool,
        run_git: &R,
        is_oid: &I,
        safe_text: &S,
    ) -> Result<Value, &'static str>
    where
        R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
        I: Fn(&str) -> bool,
        S: Fn(&str) -> bool,
    {
        let targets =
            collect_registered_targets(record, root_str, root_is_repo, is_windows, run_git);
        let summaries = summarize_targets(
            &targets,
            root_str,
            status,
            is_windows,
            allow_host_fallback,
            run_git,
            is_oid,
            safe_text,
        )?;
        self.project_for_pane(
            root_str,
            root_is_repo,
            root_repo_root,
            Some(record),
            &summaries,
            is_windows,
            safe_text,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn deep_scan_repositories<R, C, U, I, S, P>(
        &mut self,
        profile: &Path,
        base_str: &str,
        root_str: &str,
        status: &Value,
        root_is_repo: bool,
        root_repo_root: Option<&str>,
        data: &Value,
        is_windows: bool,
        run_git: &R,
        cancelled: &C,
        update_project: &mut U,
        is_oid: &I,
        safe_text: &S,
        progress: &P,
    ) -> Result<Value, &'static str>
    where
        R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
        C: Fn() -> bool,
        U: ProjectUpdater,
        I: Fn(&str) -> bool,
        S: Fn(&str) -> bool,
        P: Fn(Value),
    {
        let mut record = require_registered_project(profile, base_str, root_str, is_windows)?;
        let scan_id = match data.get("scanId") {
            None => mint_hex_id()?,
            Some(Value::String(s)) if is_valid_scan_id(s) => s.clone(),
            Some(_) => return Err(INVALID_REQUEST),
        };
        let project_val = data
            .get("project")
            .cloned()
            .unwrap_or_else(|| json!(root_str));
        let version_val = data.get("version").cloned().unwrap_or(Value::Null);

        let mut emit = |snap: scan::DeepProgressSnapshot| {
            progress(json!({
                "action": "deepScanProgress",
                "project": project_val,
                "version": version_val,
                "scanId": scan_id,
                "scannedDirs": snap.scanned_dirs,
                "maxDirs": snap.max_dirs,
                "foundCount": snap.found_count,
                "currentDepth": snap.current_depth,
                "maxDepth": snap.max_depth,
                "done": snap.done,
            }));
        };

        let discovery = deep_discover(
            root_str,
            &record.ignore_repositories,
            is_windows,
            run_git,
            cancelled,
            &mut emit,
        );

        if discovery.cancelled || cancelled() {
            return Ok(json!({
                "scannedDirs": discovery.scanned_dirs,
                "foundCount": 0,
                "addedCount": 0,
                "truncated": false,
                "cancelled": true,
                "repositories": Value::Null,
            }));
        }

        let before_shallow =
            discover_shallow(root_str, &record.ignore_repositories, is_windows, run_git);
        let before_remembered = resolve_remembered(
            root_str,
            &record.remembered_repositories,
            &record.ignore_repositories,
            &record.folders,
            is_windows,
        );

        let shallow_keys: HashSet<String> = before_shallow
            .repositories
            .iter()
            .map(|r| relative_key(r, is_windows))
            .collect();
        let mut known_keys = shallow_keys.clone();
        for rel in &before_remembered.in_project {
            known_keys.insert(relative_key(rel, is_windows));
        }

        let mut next_remembered = record.remembered_repositories.clone();
        let mut remembered_keys = remembered_key_set(&next_remembered, is_windows);
        let mut newly_remembered = Vec::new();
        let mut added_count = 0usize;
        let mut truncated = discovery.truncated;

        for relative in &discovery.repositories {
            let rkey = relative_key(relative, is_windows);
            let is_deep_or_unlisted =
                relative.split('/').count() > 2 || !shallow_keys.contains(&rkey);
            if is_deep_or_unlisted && !remembered_keys.contains(&format!("rel:{rkey}")) {
                if next_remembered.len() >= MAX_REMEMBERED_REPOSITORIES {
                    truncated = true;
                    break;
                }
                remembered_keys.insert(format!("rel:{rkey}"));
                next_remembered.push(relative.clone());
                newly_remembered.push(relative.clone());
            }
            if known_keys.insert(rkey) {
                added_count += 1;
            }
        }

        if !super::command::finish_read() {
            return Ok(
                json!({"scannedDirs":discovery.scanned_dirs,"foundCount":0,"addedCount":0,
                "truncated":false,"cancelled":true,"repositories":null}),
            );
        }
        let mutated = !newly_remembered.is_empty();
        if mutated {
            let mut hit_cap = false;
            update_project.update(|project| {
                let obj = project.as_object_mut().ok_or(super::HOST)?;
                if obj.get("archivedAt").is_some_and(|v| !v.is_null()) {
                    return Err(OPERATION_RESTRICTED);
                }
                let mut current = read_project_string_list(obj, "rememberedRepositories")?;
                let mut keys = remembered_key_set(&current, is_windows);
                for rel in &newly_remembered {
                    let rkey = format!("rel:{}", relative_key(rel, is_windows));
                    if keys.contains(&rkey) {
                        continue;
                    }
                    if current.len() >= MAX_REMEMBERED_REPOSITORIES {
                        hit_cap = true;
                        break;
                    }
                    keys.insert(rkey);
                    current.push(rel.clone());
                }
                obj.insert(
                    "rememberedRepositories".to_owned(),
                    Value::Array(current.into_iter().map(Value::String).collect()),
                );
                Ok(())
            })?;
            if hit_cap {
                truncated = true;
            }
            record.remembered_repositories = next_remembered;
        }

        // Never delegate via HOST after projects.json has been mutated.
        let repositories = self.list_for_registered_project(
            &record,
            root_str,
            status,
            root_is_repo,
            root_repo_root,
            is_windows,
            !mutated,
            run_git,
            is_oid,
            safe_text,
        )?;

        Ok(json!({
            "scannedDirs": discovery.scanned_dirs,
            "foundCount": discovery.repositories.len(),
            "addedCount": added_count,
            "truncated": truncated,
            "cancelled": false,
            "repositories": repositories,
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn add_repository<R, U, I, S>(
        &mut self,
        profile: &Path,
        base_str: &str,
        root_str: &str,
        status: &Value,
        root_is_repo: bool,
        root_repo_root: Option<&str>,
        data: &Value,
        is_windows: bool,
        run_git: &R,
        update_project: &mut U,
        is_oid: &I,
        safe_text: &S,
    ) -> Result<Value, &'static str>
    where
        R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
        U: ProjectUpdater,
        I: Fn(&str) -> bool,
        S: Fn(&str) -> bool,
    {
        let mut record = require_registered_project(profile, base_str, root_str, is_windows)?;
        let raw_path = data
            .get("repositoryPath")
            .and_then(Value::as_str)
            .ok_or(INVALID_REQUEST)?;
        if utf16_len(raw_path) > MAX_REPOSITORY_PATH_U16 || raw_path.chars().any(char::is_control) {
            return Err(INVALID_REQUEST);
        }
        let trimmed = raw_path.trim();
        if trimmed.is_empty() || !is_absolute_for_platform(trimmed, is_windows) {
            return Err(INVALID_REQUEST);
        }

        let canonical_repo = canonicalize_clean(trimmed, is_windows).ok_or(INVALID_REQUEST)?;
        if !is_existing_dir(&canonical_repo) {
            return Err(INVALID_REQUEST);
        }
        let canonical_primary = canonicalize_clean(&record.path, is_windows)
            .unwrap_or_else(|| resolve_path(&record.path, "", is_windows));

        if same_repo_path(&canonical_repo, &canonical_primary) {
            if !is_in_repository(&canonical_repo, is_windows) {
                return Err(INVALID_REQUEST);
            }
            let repositories = self.list_for_registered_project(
                &record,
                root_str,
                status,
                root_is_repo,
                root_repo_root,
                is_windows,
                true,
                run_git,
                is_oid,
                safe_text,
            )?;
            return Ok(json!({
                "alreadyPresent": true,
                "repositories": repositories,
            }));
        }

        if is_inside(&canonical_repo, &canonical_primary, is_windows) {
            if git_entry(&canonical_repo, is_windows).is_none() {
                return Err(INVALID_REQUEST);
            }
            let relative = relative_path_between(&canonical_primary, &canonical_repo, is_windows)
                .ok_or(INVALID_REQUEST)?;
            let rkey = relative_key(&relative, is_windows);

            let before_shallow =
                discover_shallow(root_str, &record.ignore_repositories, is_windows, run_git);
            let before_remembered = resolve_remembered(
                root_str,
                &record.remembered_repositories,
                &record.ignore_repositories,
                &record.folders,
                is_windows,
            );
            let in_shallow = before_shallow
                .repositories
                .iter()
                .any(|entry| relative_key(entry, is_windows) == rkey);
            let already_present = in_shallow
                || before_remembered
                    .in_project
                    .iter()
                    .any(|entry| relative_key(entry, is_windows) == rkey);
            let covered_by_shallow = relative.split('/').count() <= 2 && in_shallow;

            let was_ignored = record
                .ignore_repositories
                .iter()
                .any(|entry| relative_key(entry, is_windows) == rkey);
            let already_remembered = record.remembered_repositories.iter().any(|entry| {
                normalize_repository_path(entry)
                    .is_some_and(|norm| relative_key(&norm, is_windows) == rkey)
            });
            let need_remember = !covered_by_shallow && !already_remembered;
            if need_remember && record.remembered_repositories.len() >= MAX_REMEMBERED_REPOSITORIES
            {
                return Err(INVALID_REQUEST);
            }

            let mutated = was_ignored || need_remember;
            if mutated {
                update_project.update(|project| {
                    let obj = project.as_object_mut().ok_or(super::HOST)?;
                    if obj.get("archivedAt").is_some_and(|v| !v.is_null()) {
                        return Err(OPERATION_RESTRICTED);
                    }
                    if was_ignored {
                        let current_ignore = read_project_string_list(obj, "ignoreRepositories")?;
                        let kept: Vec<Value> = current_ignore
                            .into_iter()
                            .filter(|entry| {
                                normalize_repository_path(entry)
                                    .is_none_or(|norm| relative_key(&norm, is_windows) != rkey)
                            })
                            .map(Value::String)
                            .collect();
                        if kept.is_empty() {
                            obj.remove("ignoreRepositories");
                        } else {
                            obj.insert("ignoreRepositories".to_owned(), Value::Array(kept));
                        }
                    }
                    if need_remember {
                        let mut current_rem =
                            read_project_string_list(obj, "rememberedRepositories")?;
                        let exists = current_rem.iter().any(|entry| {
                            normalize_repository_path(entry)
                                .is_some_and(|norm| relative_key(&norm, is_windows) == rkey)
                        });
                        if !exists {
                            if current_rem.len() >= MAX_REMEMBERED_REPOSITORIES {
                                return Err(INVALID_REQUEST);
                            }
                            current_rem.push(relative.clone());
                            obj.insert(
                                "rememberedRepositories".to_owned(),
                                Value::Array(current_rem.into_iter().map(Value::String).collect()),
                            );
                        }
                    }
                    Ok(())
                })?;
                if was_ignored {
                    record
                        .ignore_repositories
                        .retain(|entry| relative_key(entry, is_windows) != rkey);
                }
                if need_remember {
                    record.remembered_repositories.push(relative);
                }
            }

            let repositories = self.list_for_registered_project(
                &record,
                root_str,
                status,
                root_is_repo,
                root_repo_root,
                is_windows,
                !mutated,
                run_git,
                is_oid,
                safe_text,
            )?;
            return Ok(json!({
                "alreadyPresent": already_present,
                "repositories": repositories,
            }));
        }

        let folders_snapshot = record.folders.clone();
        for folder in &folders_snapshot {
            if !is_existing_dir(folder) {
                continue;
            }
            let Some(canonical_folder) = canonicalize_clean(folder, is_windows) else {
                continue;
            };
            if same_repo_path(&canonical_repo, &canonical_folder) {
                if !is_in_repository(&canonical_repo, is_windows) {
                    return Err(INVALID_REQUEST);
                }
                let repositories = self.list_for_registered_project(
                    &record,
                    root_str,
                    status,
                    root_is_repo,
                    root_repo_root,
                    is_windows,
                    true,
                    run_git,
                    is_oid,
                    safe_text,
                )?;
                return Ok(json!({
                    "alreadyPresent": true,
                    "repositories": repositories,
                }));
            }
            if !is_inside(&canonical_repo, &canonical_folder, is_windows) {
                continue;
            }
            if git_entry(&canonical_repo, is_windows).is_none() {
                return Err(INVALID_REQUEST);
            }
            let Some(rel_in_folder) =
                relative_path_between(&canonical_folder, &canonical_repo, is_windows)
            else {
                continue;
            };
            let display_path = join_relative_segments(folder, &rel_in_folder, is_windows)
                .ok_or(INVALID_REQUEST)?;
            let target_key = path_key(&display_path, is_windows);
            let owner_folder_key = path_key(folder, is_windows);

            let before_remembered = resolve_remembered(
                root_str,
                &record.remembered_repositories,
                &record.ignore_repositories,
                &record.folders,
                is_windows,
            );
            let already_present = before_remembered
                .in_folders
                .iter()
                .any(|entry| path_key(entry, is_windows) == target_key);
            let already_remembered = record.remembered_repositories.iter().any(|entry| {
                is_absolute_for_platform(entry, is_windows)
                    && path_key(entry, is_windows) == target_key
            });

            let mutated = !already_remembered;
            if mutated {
                if record.remembered_repositories.len() >= MAX_REMEMBERED_REPOSITORIES {
                    return Err(INVALID_REQUEST);
                }
                update_project.update(|project| {
                    let obj = project.as_object_mut().ok_or(super::HOST)?;
                    if obj.get("archivedAt").is_some_and(|v| !v.is_null()) {
                        return Err(OPERATION_RESTRICTED);
                    }
                    let current_folders = read_project_string_list(obj, "folders")?;
                    if !current_folders
                        .iter()
                        .any(|f| path_key(f, is_windows) == owner_folder_key)
                    {
                        return Err(OPERATION_RESTRICTED);
                    }
                    let mut current_rem = read_project_string_list(obj, "rememberedRepositories")?;
                    let exists = current_rem.iter().any(|entry| {
                        is_absolute_for_platform(entry, is_windows)
                            && path_key(entry, is_windows) == target_key
                    });
                    if !exists {
                        if current_rem.len() >= MAX_REMEMBERED_REPOSITORIES {
                            return Err(INVALID_REQUEST);
                        }
                        current_rem.push(display_path.clone());
                        obj.insert(
                            "rememberedRepositories".to_owned(),
                            Value::Array(current_rem.into_iter().map(Value::String).collect()),
                        );
                    }
                    Ok(())
                })?;
                record.remembered_repositories.push(display_path);
            }

            let repositories = self.list_for_registered_project(
                &record,
                root_str,
                status,
                root_is_repo,
                root_repo_root,
                is_windows,
                !mutated,
                run_git,
                is_oid,
                safe_text,
            )?;
            return Ok(json!({
                "alreadyPresent": already_present,
                "repositories": repositories,
            }));
        }

        Err(INVALID_REQUEST)
    }

    #[allow(clippy::too_many_arguments)]
    fn project_for_pane<S>(
        &mut self,
        root_str: &str,
        root_is_repo: bool,
        root_repo_root: Option<&str>,
        registered: Option<&ProjectRecord>,
        summaries: &[RepoSummary],
        is_windows: bool,
        safe_text: &S,
    ) -> Result<Value, &'static str>
    where
        S: Fn(&str) -> bool,
    {
        let existing_by_key: HashMap<String, String> = if self
            .workspace
            .as_deref()
            .is_some_and(|w| same_repo_path(w, root_str))
        {
            self.handles
                .iter()
                .map(|(handle, entry)| (repo_path_key(&entry.root), handle.clone()))
                .collect()
        } else {
            HashMap::new()
        };

        let canonical_root = canonicalize_clean(root_str, is_windows);
        let authorized_folder_canons: Vec<(String, String)> = registered
            .map(|rec| {
                rec.folders
                    .iter()
                    .filter(|f| has_clean_absolute_path(f) && is_existing_dir(f))
                    .filter_map(|f| Some((repo_path_key(f), canonicalize_clean(f, is_windows)?)))
                    .collect()
            })
            .unwrap_or_default();

        let mut next_handles = HashMap::new();
        let mut next_github_repos = Vec::new();
        let mut seen_github = HashSet::new();
        let mut record_github = |raw: Option<&scan::GitHubRepo>| -> Value {
            let Some(gh) = raw else {
                return Value::Null;
            };
            let Some(safe) = sanitize_github_repo(&gh.owner, &gh.repo, safe_text) else {
                return Value::Null;
            };
            let key = format!(
                "{}/{}",
                safe.owner.to_ascii_lowercase(),
                safe.repo.to_ascii_lowercase()
            );
            let value = json!({ "owner": safe.owner, "repo": safe.repo });
            if seen_github.insert(key) {
                next_github_repos.push(value.clone());
            }
            value
        };

        let mut seen = HashSet::new();
        let mut repositories = Vec::new();
        let mut subrepo_count = 0usize;
        let mut budget = REPOSITORY_BUDGET;
        let mut valid_count = 0usize;

        for item in summaries {
            if !has_clean_absolute_path(&item.root) {
                continue;
            }
            let key = repo_path_key(&item.root);
            if seen.contains(&key) {
                continue;
            }

            let matches_workspace = same_repo_path(&item.root, root_str);
            let matches_root_repo = root_repo_root.is_some_and(|rr| same_repo_path(&item.root, rr));
            let is_root = root_is_repo && (matches_workspace || matches_root_repo);

            if !is_root {
                if matches_workspace || matches_root_repo || item.source == RepoSource::Root {
                    continue;
                }
                if !is_existing_dir(&item.root) {
                    continue;
                }
                let Some(canonical_item) = canonicalize_clean(&item.root, is_windows) else {
                    continue;
                };
                let rel_location = relative_subrepo_location(root_str, &item.root);
                let canon_inside_root = canonical_root
                    .as_deref()
                    .is_some_and(|cr| is_inside(&canonical_item, cr, is_windows));

                match registered {
                    None => {
                        if item.source != RepoSource::Discovered
                            || rel_location.is_none()
                            || !canon_inside_root
                        {
                            continue;
                        }
                    }
                    Some(_) => match item.source {
                        RepoSource::Discovered => {
                            if rel_location.is_none() || !canon_inside_root {
                                continue;
                            }
                        }
                        RepoSource::Added => {
                            let in_added_folder =
                                authorized_folder_canons.iter().any(|(fkey, fcanon)| {
                                    *fkey == key
                                        || same_repo_path(&canonical_item, fcanon)
                                        || is_inside(&canonical_item, fcanon, is_windows)
                                });
                            if !in_added_folder && !(rel_location.is_some() && canon_inside_root) {
                                continue;
                            }
                        }
                        RepoSource::Root => continue,
                    },
                }

                seen.insert(key.clone());
                valid_count += 1;

                let location = rel_location.map(|r| sanitize_wire_text(&r));
                let fallback_name = location.as_deref().unwrap_or("repository");
                let name = safe_name(&item.name, fallback_name);
                let branch = item
                    .branch
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(sanitize_wire_text);
                let upstream = item
                    .upstream
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .map(sanitize_wire_text);

                budget -= (utf16_len(&name)
                    + location.as_deref().map_or(0, utf16_len)
                    + branch.as_deref().map_or(0, utf16_len)
                    + upstream.as_deref().map_or(0, utf16_len)
                    + 128) as isize;
                if repositories.len() >= MAX_REPOSITORIES || budget < 0 {
                    continue;
                }

                let handle = match existing_by_key.get(&key) {
                    Some(existing) => existing.clone(),
                    None => mint_hex_id()?,
                };
                let github = record_github(item.github.as_ref());
                next_handles.insert(
                    handle.clone(),
                    RepoHandleEntry {
                        root: item.root.clone(),
                        source: item.source,
                    },
                );
                subrepo_count += 1;
                repositories.push(json!({
                    "handle": handle,
                    "name": name,
                    "location": location,
                    "source": item.source.as_str(),
                    "isRoot": false,
                    "branch": branch,
                    "upstream": upstream,
                    "ahead": item.ahead,
                    "behind": item.behind,
                    "changed": item.changed,
                    "unborn": item.unborn,
                    "failed": item.failed,
                    "github": github,
                }));
                continue;
            }

            seen.insert(key);
            valid_count += 1;

            let name = safe_name(&item.name, "root");
            let branch = item
                .branch
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(sanitize_wire_text);
            let upstream = item
                .upstream
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(sanitize_wire_text);
            let github = record_github(item.github.as_ref());

            budget -= (utf16_len(&name)
                + branch.as_deref().map_or(0, utf16_len)
                + upstream.as_deref().map_or(0, utf16_len)
                + 128) as isize;
            if repositories.len() >= MAX_REPOSITORIES || budget < 0 {
                continue;
            }

            repositories.push(json!({
                "handle": Value::Null,
                "name": name,
                "location": Value::Null,
                "source": "root",
                "isRoot": true,
                "branch": branch,
                "upstream": upstream,
                "ahead": item.ahead,
                "behind": item.behind,
                "changed": item.changed,
                "unborn": item.unborn,
                "failed": item.failed,
                "github": github,
            }));
        }

        self.workspace = Some(root_str.to_owned());
        self.root_repo_root = root_repo_root.map(str::to_owned);
        self.handles = next_handles;
        self.github_repos = next_github_repos;

        Ok(json!({
            "rootIsRepo": root_is_repo,
            "showSwitcher": subrepo_count >= 1,
            "repositories": repositories,
            "omitted": valid_count.saturating_sub(repositories.len()),
        }))
    }
}

fn require_registered_project(
    profile: &Path,
    base_str: &str,
    root_str: &str,
    is_windows: bool,
) -> Result<ProjectRecord, &'static str> {
    if !same_repo_path(root_str, base_str) {
        return Err(OPERATION_RESTRICTED);
    }
    let projects = load_projects(profile, is_windows)?;
    let Some(record) = find_project(&projects, root_str, is_windows) else {
        return Err(OPERATION_RESTRICTED);
    };
    if record.archived || !is_existing_dir(root_str) {
        return Err(OPERATION_RESTRICTED);
    }
    Ok(record.clone())
}

fn is_authorized_in_registered_project(
    record: &ProjectRecord,
    root_str: &str,
    entry: &RepoHandleEntry,
    canonical_entry: &str,
    is_windows: bool,
) -> bool {
    let ignored_set: HashSet<String> = record
        .ignore_repositories
        .iter()
        .map(|s| relative_key(s, is_windows))
        .collect();
    let Some(canonical_root) = canonicalize_clean(root_str, is_windows) else {
        return false;
    };

    match entry.source {
        RepoSource::Root => false,
        RepoSource::Discovered => {
            let Some(rel) = relative_subrepo_location(root_str, &entry.root) else {
                return false;
            };
            if !is_inside(canonical_entry, &canonical_root, is_windows)
                || git_entry(canonical_entry, is_windows).is_none()
            {
                return false;
            }
            let rkey = relative_key(&rel, is_windows);
            if ignored_set.contains(&rkey) {
                return false;
            }
            if rel.split('/').count() > 2 {
                return record.remembered_repositories.iter().any(|rem| {
                    normalize_repository_path(rem)
                        .is_some_and(|norm| relative_key(&norm, is_windows) == rkey)
                });
            }
            true
        }
        RepoSource::Added => {
            let entry_key = path_key(&entry.root, is_windows);
            for folder in &record.folders {
                if !has_clean_absolute_path(folder) || !is_existing_dir(folder) {
                    continue;
                }
                let Some(canonical_folder) = canonicalize_clean(folder, is_windows) else {
                    continue;
                };
                if path_key(folder, is_windows) == entry_key
                    || same_repo_path(canonical_entry, &canonical_folder)
                {
                    return is_in_repository(canonical_entry, is_windows);
                }
                if is_inside(canonical_entry, &canonical_folder, is_windows) {
                    if git_entry(canonical_entry, is_windows).is_none() {
                        return false;
                    }
                    return record.remembered_repositories.iter().any(|rem| {
                        is_absolute_for_platform(rem, is_windows)
                            && (path_key(rem, is_windows) == entry_key
                                || canonicalize_clean(rem, is_windows)
                                    .is_some_and(|c| same_repo_path(&c, canonical_entry)))
                    });
                }
            }
            if let Some(rel) = relative_subrepo_location(root_str, &entry.root) {
                let rkey = relative_key(&rel, is_windows);
                return !ignored_set.contains(&rkey)
                    && is_inside(canonical_entry, &canonical_root, is_windows)
                    && git_entry(canonical_entry, is_windows).is_some();
            }
            false
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct WorkspaceRepoInfo {
    pub(super) path: String,
    pub(super) name: String,
    pub(super) source: &'static str,
    pub(super) missing: bool,
}

#[derive(Debug, Clone)]
pub(super) struct WorkspaceRepoSummary {
    pub(super) branch: Option<String>,
    pub(super) unborn: bool,
    pub(super) failed: bool,
}

/// Returns the registered project's Git repositories for `workspace` multi-repo
/// detection, or `Ok(None)` when `root` is not a registered active project.
pub(super) fn workspace_multi_repo_info<R>(
    profile: &Path,
    root: &Path,
    root_is_repo: bool,
    is_windows: bool,
    run_git: &R,
) -> Result<Option<Vec<WorkspaceRepoInfo>>, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let Some(root_str) = path_to_clean_str(root, is_windows) else {
        return Err(super::HOST);
    };
    if !has_clean_absolute_path(&root_str) {
        return Err(super::HOST);
    }
    let projects = load_projects(profile, is_windows)?;
    let Some(record) = find_project(&projects, &root_str, is_windows) else {
        return Ok(None);
    };
    if record.archived {
        return Ok(None);
    }
    let targets = collect_registered_targets(record, &root_str, root_is_repo, is_windows, run_git);
    let mut rows = Vec::with_capacity(targets.len());
    for target in targets {
        let name = safe_name(&folder_name(&target.root, is_windows), &target.root);
        let missing = !is_existing_dir(&target.root);
        rows.push(WorkspaceRepoInfo {
            path: target.root,
            name,
            source: target.source.as_str(),
            missing,
        });
    }
    Ok(Some(rows))
}

/// Reads a light Git summary for a single candidate repository in a multi-repo workspace.
/// Failures are reported as `failed: true` rather than delegating via `needs_host`.
pub(super) fn summarize_workspace_repo<R>(
    repo_path: &str,
    name: &str,
    source: &str,
    is_windows: bool,
    run_git: &R,
) -> WorkspaceRepoSummary
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let repo_source = match source {
        "root" => RepoSource::Root,
        "added" => RepoSource::Added,
        _ => RepoSource::Discovered,
    };
    let target = RepoTarget {
        root: repo_path.to_owned(),
        name: name.to_owned(),
        source: repo_source,
    };
    match read_summary(
        &target,
        is_windows,
        false,
        run_git,
        &super::is_oid,
        &super::safe_text,
    ) {
        Ok(summary) => WorkspaceRepoSummary {
            branch: summary.branch,
            unborn: summary.unborn,
            failed: summary.failed,
        },
        Err(_) => WorkspaceRepoSummary {
            branch: None,
            unborn: false,
            failed: true,
        },
    }
}

/// Authorizes an explicit `repo` path for `workspaceBranches` against the
/// registered project's folders and discovered/remembered Git repositories.
pub(super) fn authorize_workspace_repo(
    profile: &Path,
    root: &Path,
    target_repo: &str,
) -> Result<(), &'static str> {
    authorize_workspace_repo_with(profile, root, target_repo, HOST_IS_WINDOWS, &super::run)
}

fn authorize_workspace_repo_with<R>(
    profile: &Path,
    root: &Path,
    target_repo: &str,
    is_windows: bool,
    run_git: &R,
) -> Result<(), &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    if !has_clean_absolute_path(target_repo) || target_repo.chars().any(char::is_control) {
        return Err(INVALID_REQUEST);
    }
    let root_str = path_to_clean_str(root, is_windows).ok_or(super::HOST)?;
    if !has_clean_absolute_path(&root_str) {
        return Err(OPERATION_RESTRICTED);
    }
    if same_repo_path(target_repo, &root_str) {
        return Ok(());
    }
    let projects = load_projects(profile, is_windows)?;
    let Some(record) = find_project(&projects, &root_str, is_windows) else {
        return Err(OPERATION_RESTRICTED);
    };
    if record.archived || !is_existing_dir(&root_str) || !is_existing_dir(target_repo) {
        return Err(OPERATION_RESTRICTED);
    }
    let target_key = repo_path_key(target_repo);
    if record
        .folders
        .iter()
        .any(|f| has_clean_absolute_path(f) && is_existing_dir(f) && repo_path_key(f) == target_key)
    {
        return Ok(());
    }
    let targets = collect_registered_targets(record, &root_str, false, is_windows, run_git);
    if targets
        .iter()
        .any(|t| is_existing_dir(&t.root) && repo_path_key(&t.root) == target_key)
    {
        return Ok(());
    }
    Err(OPERATION_RESTRICTED)
}

// Project metadata and the Git view must agree about nested and added roots.
pub(in crate::desktop) fn project_repositories(
    path: &str,
    folders: &[String],
    ignored: &[String],
    remembered: &[String],
) -> Vec<Value> {
    let record = ProjectRecord {
        path: path.into(),
        folders: folders.to_vec(),
        ignore_repositories: ignored.to_vec(),
        remembered_repositories: remembered.to_vec(),
        archived: false,
    };
    let mut targets =
        collect_registered_targets(&record, path, false, HOST_IS_WINDOWS, &super::run);
    let mut rows = Vec::new();
    let mut insert = |root: &str, source: &str, git: bool| {
        let mut row = json!({"path":root,"name":safe_name(&folder_name(root, HOST_IS_WINDOWS), root),"source":source,"git":git});
        if !is_existing_dir(root) {
            row["missing"] = json!(true);
        }
        rows.push(row);
    };
    let has_root = targets.first().is_some_and(|target| target.root == path);
    insert(path, "root", has_root);
    for target in targets.drain(..).skip(usize::from(has_root)) {
        insert(&target.root, target.source.as_str(), true);
    }
    for extra in folders {
        if !is_in_repository(extra, HOST_IS_WINDOWS) || !is_existing_dir(extra) {
            insert(extra, "added", false);
        }
    }
    rows
}

fn collect_registered_targets<R>(
    record: &ProjectRecord,
    root_str: &str,
    root_is_repo: bool,
    is_windows: bool,
    run_git: &R,
) -> Vec<RepoTarget>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    let shallow = discover_shallow(root_str, &record.ignore_repositories, is_windows, run_git);
    let remembered = resolve_remembered(
        root_str,
        &record.remembered_repositories,
        &record.ignore_repositories,
        &record.folders,
        is_windows,
    );

    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(repo_path_key(root_str));

    if root_is_repo || shallow.in_repository {
        targets.push(RepoTarget {
            root: root_str.to_owned(),
            name: folder_name(root_str, is_windows),
            source: RepoSource::Root,
        });
    }

    for relative in shallow
        .repositories
        .iter()
        .chain(remembered.in_project.iter())
    {
        let Some(folder) = join_relative_segments(root_str, relative, is_windows) else {
            continue;
        };
        let key = repo_path_key(&folder);
        if !seen.insert(key) {
            continue;
        }
        let name = relative.rsplit('/').next().unwrap_or(relative).to_owned();
        targets.push(RepoTarget {
            root: folder,
            name,
            source: RepoSource::Discovered,
        });
    }

    for folder in &record.folders {
        if !has_clean_absolute_path(folder) {
            continue;
        }
        let key = repo_path_key(folder);
        if !seen.insert(key) {
            continue;
        }
        if !is_existing_dir(folder) || !is_in_repository(folder, is_windows) {
            continue;
        }
        targets.push(RepoTarget {
            root: folder.clone(),
            name: folder_name(folder, is_windows),
            source: RepoSource::Added,
        });
    }

    for folder in &remembered.in_folders {
        if !has_clean_absolute_path(folder) || !is_existing_dir(folder) {
            continue;
        }
        let key = repo_path_key(folder);
        if !seen.insert(key) {
            continue;
        }
        targets.push(RepoTarget {
            root: folder.clone(),
            name: folder_name(folder, is_windows),
            source: RepoSource::Added,
        });
    }

    targets
}

fn collect_worktree_targets(
    root_str: &str,
    entries: &[state::WorktreeRepoEntry],
    is_windows: bool,
) -> Vec<RepoTarget> {
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if !has_clean_absolute_path(&entry.path) || !is_existing_dir(&entry.path) {
            continue;
        }
        let key = repo_path_key(&entry.path);
        if !seen.insert(key) {
            continue;
        }
        let source = if same_repo_path(&entry.path, root_str) {
            RepoSource::Root
        } else if relative_subrepo_location(root_str, &entry.path).is_some() {
            RepoSource::Discovered
        } else {
            RepoSource::Added
        };
        targets.push(RepoTarget {
            root: entry.path.clone(),
            name: folder_name(&entry.repo, is_windows),
            source,
        });
    }
    targets
}

fn collect_unregistered_targets<R>(
    root_str: &str,
    root_is_repo: bool,
    is_windows: bool,
    run_git: &R,
) -> Vec<RepoTarget>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
{
    if !is_existing_dir(root_str) {
        return Vec::new();
    }
    let shallow = discover_shallow(root_str, &[], is_windows, run_git);
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    seen.insert(repo_path_key(root_str));

    if root_is_repo || shallow.in_repository {
        targets.push(RepoTarget {
            root: root_str.to_owned(),
            name: folder_name(root_str, is_windows),
            source: RepoSource::Root,
        });
    }

    for relative in &shallow.repositories {
        let Some(folder) = join_relative_segments(root_str, relative, is_windows) else {
            continue;
        };
        let key = repo_path_key(&folder);
        if !seen.insert(key) {
            continue;
        }
        let name = relative.rsplit('/').next().unwrap_or(relative).to_owned();
        targets.push(RepoTarget {
            root: folder,
            name,
            source: RepoSource::Discovered,
        });
    }

    targets
}

#[allow(clippy::too_many_arguments)]
fn summarize_targets<R, I, S>(
    targets: &[RepoTarget],
    root_str: &str,
    status: &Value,
    is_windows: bool,
    allow_host_fallback: bool,
    run_git: &R,
    is_oid: &I,
    safe_text: &S,
) -> Result<Vec<RepoSummary>, &'static str>
where
    R: Fn(&Path, &[&str]) -> Result<String, &'static str>,
    I: Fn(&str) -> bool,
    S: Fn(&str) -> bool,
{
    let mut out = Vec::with_capacity(targets.len());
    for target in targets {
        if target.source == RepoSource::Root
            && same_repo_path(&target.root, root_str)
            && let Some(from_status) = summary_from_root_status(target, status, safe_text)
        {
            out.push(from_status);
            continue;
        }
        let summary = read_summary(
            target,
            is_windows,
            allow_host_fallback,
            run_git,
            is_oid,
            safe_text,
        )?;
        out.push(summary);
    }
    Ok(out)
}

fn derive_root_repo_root(root_str: &str, status: &Value, is_windows: bool) -> Option<String> {
    if status.get("kind").and_then(Value::as_str) != Some("repo") {
        return None;
    }
    let Some(prefix) = status
        .get("workspacePrefix")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Some(root_str.to_owned());
    };
    let mut cur = root_str.to_owned();
    for seg in prefix.split('/') {
        if seg.is_empty() {
            continue;
        }
        let parent = dirname_for_platform(&cur, is_windows);
        if parent == cur {
            return Some(root_str.to_owned());
        }
        cur = parent;
    }
    Some(cur)
}

fn remembered_key_set(entries: &[String], is_windows: bool) -> HashSet<String> {
    let mut set = HashSet::with_capacity(entries.len());
    for entry in entries {
        if let Some(norm) = normalize_repository_path(entry) {
            set.insert(format!("rel:{}", relative_key(&norm, is_windows)));
        } else {
            set.insert(format!("abs:{}", path_key(entry, is_windows)));
        }
    }
    set
}

fn read_project_string_list(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Vec<String>, &'static str> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                if let Some(s) = item.as_str() {
                    out.push(s.to_owned());
                }
            }
            Ok(out)
        }
        Some(_) => Err(super::HOST),
    }
}

fn is_valid_handle(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_valid_scan_id(value: &str) -> bool {
    (1..=MAX_SCAN_ID_LEN).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn mint_hex_id() -> Result<String, &'static str> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| REQUEST_FAILED)?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn sanitize_wire_text(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
    redact_log_text(&clean)
}

fn safe_name(raw_name: &str, fallback: &str) -> String {
    let trimmed = raw_name.trim();
    let base = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    let redacted = sanitize_wire_text(base);
    let truncated: String = redacted.chars().take(MAX_SAFE_NAME_CHARS).collect();
    if truncated.is_empty() {
        fallback.to_owned()
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "kettu-desktop-git-repos-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            let canon = fs::canonicalize(&dir).unwrap_or(dir);
            let clean = path_to_clean_str(&canon, HOST_IS_WINDOWS).expect("utf8 path");
            Self(PathBuf::from(clean))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn run_test_git(dir: &Path, args: &[&str]) -> Result<String, &'static str> {
        if args.first() == Some(&"check-ignore") {
            return super::super::run(dir, args);
        }
        let null_config = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", null_config)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .output()
            .map_err(|_| super::super::HOST)?;
        if !out.status.success() {
            return Err(super::super::HOST);
        }
        String::from_utf8(out.stdout).map_err(|_| super::super::HOST)
    }

    fn init_git_repo(dir: &Path, remote_url: Option<&str>, commit: bool) {
        fs::create_dir_all(dir).expect("mkdir repo");
        run_test_git(dir, &["init", "-b", "main"])
            .or_else(|_| run_test_git(dir, &["init"]))
            .expect("git init");
        run_test_git(dir, &["config", "user.name", "Test User"]).expect("user.name");
        run_test_git(dir, &["config", "user.email", "test@example.invalid"]).expect("user.email");
        if let Some(url) = remote_url {
            run_test_git(dir, &["remote", "add", "origin", url]).expect("remote add");
        }
        if commit {
            fs::write(dir.join("README.md"), "hello\n").expect("write readme");
            run_test_git(dir, &["add", "README.md"]).expect("git add");
            run_test_git(dir, &["commit", "-m", "initial"]).expect("git commit");
        }
    }

    fn write_projects_json(profile: &Path, projects: Value) {
        let state_dir = profile.join("state");
        fs::create_dir_all(&state_dir).expect("mkdir state");
        let payload = json!({
            "version": 1,
            "projects": projects,
        });
        fs::write(
            state_dir.join("projects.json"),
            serde_json::to_string_pretty(&payload).expect("serialize projects"),
        )
        .expect("write projects.json");
    }

    fn write_sessions_json(profile: &Path, sessions: Value) {
        let state_dir = profile.join("state");
        fs::create_dir_all(&state_dir).expect("mkdir state");
        let payload = json!({
            "version": 1,
            "sessions": sessions,
        });
        fs::write(
            state_dir.join("sessions.json"),
            serde_json::to_string_pretty(&payload).expect("serialize sessions"),
        )
        .expect("write sessions.json");
    }

    struct TestProjectUpdater<'a> {
        profile: &'a Path,
        base: &'a Path,
    }

    impl ProjectUpdater for TestProjectUpdater<'_> {
        fn update(
            &mut self,
            edit: impl FnOnce(&mut Value) -> Result<(), &'static str>,
        ) -> Result<(), &'static str> {
            let file = self.profile.join("state").join("projects.json");
            let raw = fs::read_to_string(&file).map_err(|_| super::super::HOST)?;
            let mut doc: Value = serde_json::from_str(&raw).map_err(|_| super::super::HOST)?;
            let base_str =
                path_to_clean_str(self.base, HOST_IS_WINDOWS).ok_or(super::super::HOST)?;
            let base_key = path_key(&base_str, HOST_IS_WINDOWS);
            let projects = doc
                .get_mut("projects")
                .and_then(Value::as_array_mut)
                .ok_or(super::super::HOST)?;
            let target = projects
                .iter_mut()
                .find(|item| {
                    item.get("path")
                        .and_then(Value::as_str)
                        .is_some_and(|p| path_key(p, HOST_IS_WINDOWS) == base_key)
                })
                .ok_or(OPERATION_RESTRICTED)?;
            edit(target)?;
            fs::write(
                &file,
                serde_json::to_string_pretty(&doc).map_err(|_| REQUEST_FAILED)?,
            )
            .map_err(|_| REQUEST_FAILED)?;
            Ok(())
        }
    }

    fn test_fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
        let obj = data.as_object().ok_or(INVALID_REQUEST)?;
        for key in ["action", "project", "version"]
            .into_iter()
            .chain(required.iter().copied())
        {
            if !obj.contains_key(key) {
                return Err(INVALID_REQUEST);
            }
        }
        for key in obj.keys() {
            let k = key.as_str();
            if k != "action"
                && k != "project"
                && k != "version"
                && !required.contains(&k)
                && !optional.contains(&k)
            {
                return Err(INVALID_REQUEST);
            }
        }
        Ok(())
    }

    fn test_is_oid(s: &str) -> bool {
        (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
    }

    fn test_safe_text(text: &str) -> bool {
        !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            && redact_log_text(text) == text
    }

    fn make_symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
    }

    #[test]
    fn container_discovers_shallow_remembered_added_ignores_and_mints_stable_handles() {
        let tmp = TempDir::new("container");
        let profile = tmp.path().join("profile");
        let container = tmp.path().join("workspace");
        let web = container.join("packages").join("web");
        let api = container.join("packages").join("api");
        let ignored_repo = container.join("packages").join("ignored-one");
        let deep_repo = container.join("deep").join("a").join("b").join("svc");
        let external = tmp.path().join("shared-lib");
        let missing_ext = tmp.path().join("missing-ext");

        init_git_repo(&web, Some("https://github.com/octo/web.git"), true);
        fs::write(web.join("dirty.txt"), "change\n").expect("dirty file");
        init_git_repo(&api, None, false);
        init_git_repo(&ignored_repo, None, true);
        init_git_repo(&deep_repo, Some("git@github.com:octo/svc.git"), true);
        init_git_repo(&external, None, true);

        write_projects_json(
            &profile,
            json!([{
                "path": container.to_string_lossy(),
                "name": "workspace",
                "addedAt": 1000,
                "lastOpenedAt": 2000,
                "folders": [external.to_string_lossy(), missing_ext.to_string_lossy()],
                "ignoreRepositories": ["packages/ignored-one"],
                "rememberedRepositories": ["deep/a/b/svc"]
            }]),
        );

        let mut repos = Repositories::default();
        let status = json!({ "kind": "empty" });
        let req = json!({
            "action": "repositories",
            "project": container.to_string_lossy(),
            "version": 1
        });
        let mut update = TestProjectUpdater {
            profile: &profile,
            base: &container,
        };

        let first = repos
            .handle_with(
                &profile,
                &container,
                &container,
                &status,
                &req,
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            )
            .expect("repositories succeeds");

        assert_eq!(first["rootIsRepo"], false);
        assert_eq!(first["showSwitcher"], true);
        assert_eq!(first["omitted"], 0);
        let list = first["repositories"]
            .as_array()
            .expect("repositories array");
        assert_eq!(list.len(), 4);

        let names: Vec<&str> = list.iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["api", "web", "svc", "shared-lib"]);
        assert_eq!(list[0]["unborn"], true);
        assert_eq!(list[1]["location"], "packages/web");
        assert_eq!(list[1]["changed"], 1);
        assert_eq!(list[1]["github"], json!({"owner": "octo", "repo": "web"}));
        assert_eq!(list[2]["location"], "deep/a/b/svc");
        assert_eq!(list[2]["source"], "discovered");
        assert_eq!(list[3]["location"], Value::Null);
        assert_eq!(list[3]["source"], "added");

        let web_handle = list[1]["handle"].as_str().expect("web handle").to_owned();
        let ext_handle = list[3]["handle"].as_str().expect("ext handle").to_owned();
        assert!(is_valid_handle(&web_handle));
        assert!(is_valid_handle(&ext_handle));

        assert_eq!(
            repos.github_repos(),
            vec![
                json!({"owner": "octo", "repo": "web"}),
                json!({"owner": "octo", "repo": "svc"}),
            ]
        );

        let resolved_web = repos
            .resolve_with(
                &profile,
                &container,
                &container,
                &web_handle,
                HOST_IS_WINDOWS,
            )
            .expect("resolve web");
        assert!(same_repo_path(
            resolved_web.to_str().unwrap(),
            web.to_str().unwrap()
        ));
        let resolved_ext = repos
            .resolve_with(
                &profile,
                &container,
                &container,
                &ext_handle,
                HOST_IS_WINDOWS,
            )
            .expect("resolve external");
        assert!(same_repo_path(
            resolved_ext.to_str().unwrap(),
            external.to_str().unwrap()
        ));

        // Second call preserves handles for unchanged repositories.
        let second = repos
            .handle_with(
                &profile,
                &container,
                &container,
                &status,
                &json!({
                    "action": "rescanRepositories",
                    "project": container.to_string_lossy(),
                    "version": 1
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            )
            .expect("rescan succeeds");
        assert_eq!(second["repositories"][1]["handle"], web_handle);

        // Archiving the project revokes subrepo resolve immediately.
        write_projects_json(
            &profile,
            json!([{
                "path": container.to_string_lossy(),
                "name": "workspace",
                "addedAt": 1000,
                "lastOpenedAt": 2000,
                "archivedAt": 3000,
                "folders": [external.to_string_lossy()],
            }]),
        );
        assert_eq!(
            repos.resolve_with(
                &profile,
                &container,
                &container,
                &web_handle,
                HOST_IS_WINDOWS
            ),
            Err(OPERATION_RESTRICTED)
        );
        assert_eq!(
            repos.resolve_with(
                &profile,
                &container,
                &container,
                &"f".repeat(32),
                HOST_IS_WINDOWS
            ),
            Err(INVALID_REQUEST)
        );
    }

    #[test]
    fn deep_scan_persists_deep_repos_emits_progress_and_honors_cancellation() {
        let tmp = TempDir::new("deep");
        let profile = tmp.path().join("profile");
        let project = tmp.path().join("proj");
        let deep_one = project.join("a").join("b").join("c").join("r1");
        let deep_two = project.join("a").join("b").join("d").join("r2");
        let ignored_dir = project.join("node_modules").join("fake-repo");
        init_git_repo(&deep_one, None, true);
        init_git_repo(&deep_two, None, true);
        init_git_repo(&ignored_dir, None, true);

        write_projects_json(
            &profile,
            json!([{
                "path": project.to_string_lossy(),
                "name": "proj",
                "addedAt": 1000,
                "lastOpenedAt": 2000
            }]),
        );

        // 1. Cancelled deep scan stops without writing projects.json and emits done: true.
        let mut repos = Repositories::default();
        let status = json!({ "kind": "empty" });
        let checks = AtomicUsize::new(0);
        let cancel_flag = AtomicBool::new(false);
        let events = RefCell::new(Vec::new());
        let mut update = TestProjectUpdater {
            profile: &profile,
            base: &project,
        };

        let cancelled_res = repos
            .handle_with(
                &profile,
                &project,
                &project,
                &status,
                &json!({
                    "action": "deepScanRepositories",
                    "project": project.to_string_lossy(),
                    "version": 7,
                    "scanId": "scan-cancel"
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| {
                    if checks.fetch_add(1, Ordering::SeqCst) >= 3 {
                        cancel_flag.store(true, Ordering::SeqCst);
                    }
                    cancel_flag.load(Ordering::SeqCst)
                },
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|ev| events.borrow_mut().push(ev),
            )
            .expect("cancelled deep scan succeeds");

        assert_eq!(cancelled_res["cancelled"], true);
        assert_eq!(cancelled_res["repositories"], Value::Null);
        assert_eq!(cancelled_res["addedCount"], 0);
        let emitted = events.borrow();
        assert!(emitted.iter().any(|e| e["action"] == "deepScanProgress"
            && e["scanId"] == "scan-cancel"
            && e["done"] == true));
        drop(emitted);

        let after_cancel: Value =
            serde_json::from_str(&fs::read_to_string(profile.join("state/projects.json")).unwrap())
                .unwrap();
        assert!(
            after_cancel["projects"][0]
                .get("rememberedRepositories")
                .is_none()
        );

        // 2. Full deep scan discovers deep repos, skips node_modules, and persists rememberedRepositories.
        events.borrow_mut().clear();
        let full_res = repos
            .handle_with(
                &profile,
                &project,
                &project,
                &status,
                &json!({
                    "action": "deepScanRepositories",
                    "project": project.to_string_lossy(),
                    "version": 7,
                    "scanId": "scan-full"
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|ev| events.borrow_mut().push(ev),
            )
            .expect("full deep scan succeeds");

        assert_eq!(full_res["cancelled"], false);
        assert_eq!(full_res["foundCount"], 2);
        assert_eq!(full_res["addedCount"], 2);
        let found_list = full_res["repositories"]["repositories"].as_array().unwrap();
        assert_eq!(found_list.len(), 2);
        assert!(events.borrow().last().is_some_and(|e| e["done"] == true));

        let persisted: Value =
            serde_json::from_str(&fs::read_to_string(profile.join("state/projects.json")).unwrap())
                .unwrap();
        let rem = persisted["projects"][0]["rememberedRepositories"]
            .as_array()
            .expect("rememberedRepositories persisted");
        assert_eq!(rem, &vec![json!("a/b/c/r1"), json!("a/b/d/r2")]);
    }

    #[test]
    fn add_repository_validates_containment_restores_ignored_and_supports_added_folders() {
        let tmp = TempDir::new("add");
        let profile = tmp.path().join("profile");
        let project = tmp.path().join("proj");
        let deep = project.join("x").join("y").join("z").join("deep-repo");
        let deep_sub = deep.join("src");
        let ignored = project.join("packages").join("restored");
        let extra_folder = tmp.path().join("extra");
        let extra_nested = extra_folder.join("a").join("b").join("nested");
        let outside = tmp.path().join("outside-repo");
        let plain = project.join("plain-dir");

        init_git_repo(&deep, None, true);
        fs::create_dir_all(&deep_sub).expect("mkdir sub");
        init_git_repo(&ignored, None, true);
        init_git_repo(&extra_nested, None, true);
        init_git_repo(&outside, None, true);
        fs::create_dir_all(&plain).expect("mkdir plain");

        write_projects_json(
            &profile,
            json!([{
                "path": project.to_string_lossy(),
                "name": "proj",
                "addedAt": 1000,
                "lastOpenedAt": 2000,
                "folders": [extra_folder.to_string_lossy()],
                "ignoreRepositories": ["packages/restored"]
            }]),
        );

        let mut repos = Repositories::default();
        let status = json!({ "kind": "empty" });
        let mut update = TestProjectUpdater {
            profile: &profile,
            base: &project,
        };

        let mut add = |target: &Path| {
            repos.handle_with(
                &profile,
                &project,
                &project,
                &status,
                &json!({
                    "action": "addRepository",
                    "project": project.to_string_lossy(),
                    "version": 1,
                    "repositoryPath": target.to_string_lossy()
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            )
        };

        // Reject outside repo, plain dir, and non-root subdirectory of a git repo.
        assert_eq!(add(&outside), Err(INVALID_REQUEST));
        assert_eq!(add(&plain), Err(INVALID_REQUEST));
        assert_eq!(add(&deep_sub), Err(INVALID_REQUEST));

        // Reject symlink inside project escaping outside.
        let escape_link = project.join("symlink-escape");
        if make_symlink_dir(&outside, &escape_link) {
            assert_eq!(add(&escape_link), Err(INVALID_REQUEST));
        }

        // Add deep repo inside project (first time: alreadyPresent = false, repeat: true).
        let added_deep = add(&deep).expect("add deep repo");
        assert_eq!(added_deep["alreadyPresent"], false);
        let repeat_deep = add(&deep).expect("repeat deep repo");
        assert_eq!(repeat_deep["alreadyPresent"], true);

        // Restore a previously ignored repository.
        let restored = add(&ignored).expect("restore ignored");
        assert_eq!(restored["alreadyPresent"], false);
        let restored_names: Vec<&str> = restored["repositories"]["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert!(restored_names.contains(&"restored"));

        // Add nested repo inside an attached extra folder.
        let added_extra = add(&extra_nested).expect("add extra nested");
        assert_eq!(added_extra["alreadyPresent"], false);
        let extra_entry = added_extra["repositories"]["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "nested")
            .expect("nested entry present");
        assert_eq!(extra_entry["source"], "added");
        assert_eq!(extra_entry["location"], Value::Null);
        let nested_handle = extra_entry["handle"].as_str().unwrap().to_owned();
        assert!(
            repos
                .resolve_with(
                    &profile,
                    &project,
                    &project,
                    &nested_handle,
                    HOST_IS_WINDOWS
                )
                .is_ok()
        );

        // Removing the extra folder from projects.json immediately revokes its handle.
        write_projects_json(
            &profile,
            json!([{
                "path": project.to_string_lossy(),
                "name": "proj",
                "addedAt": 1000,
                "lastOpenedAt": 2000,
                "rememberedRepositories": [extra_nested.to_string_lossy()]
            }]),
        );
        assert_eq!(
            repos.resolve_with(
                &profile,
                &project,
                &project,
                &nested_handle,
                HOST_IS_WINDOWS
            ),
            Err(OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn worktree_enforces_strict_containment_and_blocks_project_mutations() {
        let tmp = TempDir::new("worktree");
        let profile = tmp.path().join("profile");
        let main_proj = tmp.path().join("main-proj");
        let external = tmp.path().join("external");
        let wt_dir = tmp.path().join("wt-1");
        let wt_child = wt_dir.join("services").join("worker");

        init_git_repo(&main_proj, None, true);
        init_git_repo(&external, None, true);
        init_git_repo(&wt_dir, None, true);
        init_git_repo(&wt_child, None, true);

        write_projects_json(
            &profile,
            json!([{
                "path": main_proj.to_string_lossy(),
                "name": "main-proj",
                "addedAt": 1000,
                "lastOpenedAt": 2000,
                "folders": [external.to_string_lossy()]
            }]),
        );
        write_sessions_json(
            &profile,
            json!([{
                "id": "s1",
                "projectPath": main_proj.to_string_lossy(),
                "worktree": {
                    "path": wt_dir.to_string_lossy(),
                    "repositories": [
                        { "repo": main_proj.to_string_lossy(), "path": wt_dir.to_string_lossy() },
                        { "repo": main_proj.join("services/worker").to_string_lossy(), "path": wt_child.to_string_lossy() },
                        { "repo": external.to_string_lossy(), "path": external.to_string_lossy() }
                    ]
                }
            }]),
        );

        let mut repos = Repositories::default();
        let wt_status = json!({
            "kind": "repo",
            "workspacePrefix": Value::Null,
            "branch": "wt-1",
            "oid": "1".repeat(40),
            "upstream": Value::Null,
            "remote": Value::Null,
            "files": [],
            "omitted": 0
        });
        let mut update = TestProjectUpdater {
            profile: &profile,
            base: &main_proj,
        };

        let listed = repos
            .handle_with(
                &profile,
                &main_proj,
                &wt_dir,
                &wt_status,
                &json!({
                    "action": "repositories",
                    "project": wt_dir.to_string_lossy(),
                    "version": 1
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            )
            .expect("worktree repositories succeeds");

        assert_eq!(listed["rootIsRepo"], true);
        assert_eq!(listed["showSwitcher"], true);
        let entries = listed["repositories"].as_array().unwrap();
        // External repo outside worktree must be filtered out.
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["isRoot"], true);
        assert_eq!(entries[0]["handle"], Value::Null);
        assert_eq!(entries[1]["location"], "services/worker");
        assert_eq!(entries[1]["isRoot"], false);

        let child_handle = entries[1]["handle"].as_str().unwrap().to_owned();
        assert!(
            repos
                .resolve_with(
                    &profile,
                    &main_proj,
                    &wt_dir,
                    &child_handle,
                    HOST_IS_WINDOWS
                )
                .is_ok()
        );

        // Project-level scan/add mutations are blocked on non-registered worktree roots.
        for action_req in [
            json!({ "action": "rescanRepositories", "project": wt_dir.to_string_lossy(), "version": 1 }),
            json!({ "action": "deepScanRepositories", "project": wt_dir.to_string_lossy(), "version": 1 }),
            json!({
                "action": "addRepository",
                "project": wt_dir.to_string_lossy(),
                "version": 1,
                "repositoryPath": wt_child.to_string_lossy()
            }),
        ] {
            assert_eq!(
                repos.handle_with(
                    &profile,
                    &main_proj,
                    &wt_dir,
                    &wt_status,
                    &action_req,
                    HOST_IS_WINDOWS,
                    &test_fields,
                    &run_test_git,
                    &|| false,
                    &mut update,
                    &test_is_oid,
                    &test_safe_text,
                    &|_| {},
                ),
                Err(OPERATION_RESTRICTED)
            );
        }
    }

    #[test]
    fn submodule_vs_linked_worktree_gitignore_redaction_and_validation() {
        let tmp = TempDir::new("edge");
        let profile = tmp.path().join("profile");
        let root_repo = tmp.path().join("mono");
        init_git_repo(&root_repo, Some("https://github.com/octo/mono.git"), true);

        // Git-ignored nested repo should be excluded by check-ignore.
        fs::write(root_repo.join(".gitignore"), "ignored-sub/\n").expect("write .gitignore");
        let git_ignored_sub = root_repo.join("ignored-sub");
        init_git_repo(&git_ignored_sub, None, true);

        // Submodule under .git/modules/sub-a should be discovered.
        let mod_dir = root_repo.join(".git").join("modules").join("sub-a");
        init_git_repo(&mod_dir, None, false);
        let sub_mod = root_repo.join("sub-a");
        fs::create_dir_all(&sub_mod).expect("mkdir sub-a");
        fs::write(sub_mod.join(".git"), "gitdir: ../.git/modules/sub-a/.git\n")
            .expect("write submodule .git");

        // Linked worktree pointer inside project should be skipped.
        let fake_wt_git = root_repo.join(".git").join("worktrees").join("wt-link");
        fs::create_dir_all(&fake_wt_git).expect("mkdir wt gitdir");
        fs::write(fake_wt_git.join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
        fs::write(fake_wt_git.join("commondir"), "../..\n").expect("commondir");
        let linked = root_repo.join("wt-link");
        fs::create_dir_all(&linked).expect("mkdir wt-link");
        fs::write(linked.join(".git"), "gitdir: ../.git/worktrees/wt-link\n")
            .expect("write linked .git");

        // Normal nested repo with secret-like branch name gets redacted cleanly.
        let normal_sub = root_repo.join("child");
        init_git_repo(&normal_sub, None, true);
        run_test_git(
            &normal_sub,
            &[
                "checkout",
                "-b",
                "feat/ghp_123456789012345678901234567890123456",
            ],
        )
        .expect("checkout secret branch");

        write_projects_json(
            &profile,
            json!([{
                "path": root_repo.to_string_lossy(),
                "name": "mono",
                "addedAt": 1000,
                "lastOpenedAt": 2000
            }]),
        );

        let mut repos = Repositories::default();
        let root_status = json!({
            "kind": "repo",
            "workspacePrefix": Value::Null,
            "branch": "main",
            "oid": "2".repeat(40),
            "upstream": { "name": "origin/main", "ahead": 1, "behind": 0 },
            "remote": { "name": "origin", "provider": "github", "github": { "owner": "octo", "repo": "mono" } },
            "files": [],
            "omitted": 0
        });
        let mut update = TestProjectUpdater {
            profile: &profile,
            base: &root_repo,
        };

        let listed = repos
            .handle_with(
                &profile,
                &root_repo,
                &root_repo,
                &root_status,
                &json!({
                    "action": "repositories",
                    "project": root_repo.to_string_lossy(),
                    "version": 1
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            )
            .expect("repositories succeeds");

        assert_eq!(listed["rootIsRepo"], true);
        assert_eq!(listed["showSwitcher"], true);
        let names: Vec<&str> = listed["repositories"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["mono", "child", "sub-a"]);
        assert_eq!(listed["repositories"][0]["upstream"], "origin/main");
        assert_eq!(listed["repositories"][0]["ahead"], 1);
        let child_branch = listed["repositories"][1]["branch"].as_str().unwrap();
        assert!(!child_branch.contains("ghp_123456789012345678901234567890123456"));
        assert!(child_branch.contains("<redacted>"));

        let child_handle = listed["repositories"][1]["handle"]
            .as_str()
            .unwrap()
            .to_owned();
        // Handle minted for mono cannot resolve against a different workspace root.
        assert_eq!(
            repos.resolve_with(
                &profile,
                &normal_sub,
                &normal_sub,
                &child_handle,
                HOST_IS_WINDOWS
            ),
            Err(INVALID_REQUEST)
        );

        // Invalid scanId and blank repositoryPath fail with invalid_request.
        assert_eq!(
            repos.handle_with(
                &profile,
                &root_repo,
                &root_repo,
                &root_status,
                &json!({
                    "action": "deepScanRepositories",
                    "project": root_repo.to_string_lossy(),
                    "version": 1,
                    "scanId": "bad/id"
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            ),
            Err(INVALID_REQUEST)
        );
        assert_eq!(
            repos.handle_with(
                &profile,
                &root_repo,
                &root_repo,
                &root_status,
                &json!({
                    "action": "addRepository",
                    "project": root_repo.to_string_lossy(),
                    "version": 1,
                    "repositoryPath": "   "
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            ),
            Err(INVALID_REQUEST)
        );

        // Pending project-move marker delegates via HOST before any side effect.
        fs::write(
            profile.join("state").join("project-move-request.json"),
            "{}",
        )
        .expect("write move marker");
        assert_eq!(
            repos.handle_with(
                &profile,
                &root_repo,
                &root_repo,
                &root_status,
                &json!({
                    "action": "repositories",
                    "project": root_repo.to_string_lossy(),
                    "version": 1
                }),
                HOST_IS_WINDOWS,
                &test_fields,
                &run_test_git,
                &|| false,
                &mut update,
                &test_is_oid,
                &test_safe_text,
                &|_| {},
            ),
            Err(super::super::HOST)
        );
    }
}
