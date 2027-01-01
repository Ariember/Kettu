//! Reuse an existing checkout without claiming ownership or running setup.
use super::*;
use std::path::{Component, PathBuf};

const MISSING: &str = "worktree_missing";

fn directory(path: &Path) -> ResultOf<PathBuf> {
    if !path.is_absolute()
        || path.components().any(|p| matches!(p, Component::ParentDir))
        || path.to_string_lossy().chars().any(char::is_control)
    {
        return Err(INVALID);
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(RESTRICTED);
    }
    for part in path.ancestors() {
        let meta = fs::symlink_metadata(part).map_err(|_| MISSING)?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(RESTRICTED);
        }
    }
    fs::canonicalize(path).map_err(|_| MISSING)
}

fn read_metadata(path: &Path, limit: u64) -> ResultOf<String> {
    use std::io::Read;
    let meta = fs::symlink_metadata(path).map_err(|_| MISSING)?;
    if !meta.is_file() || is_symlink_or_reparse(&meta) || meta.len() > limit {
        return Err(RESTRICTED);
    }
    let mut data = String::new();
    fs::File::open(path)
        .map_err(|_| MISSING)?
        .take(limit + 1)
        .read_to_string(&mut data)
        .map_err(|_| MISSING)?;
    if data.len() as u64 > limit || data.contains('\0') {
        return Err(RESTRICTED);
    }
    Ok(data.trim_end().to_owned())
}

fn metadata_path(root: &Path, path: &str) -> ResultOf<PathBuf> {
    if path.is_empty() || path.chars().any(char::is_control) {
        return Err(RESTRICTED);
    }
    let joined = root.join(path);
    #[cfg(windows)]
    if !matches!(joined.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return Err(RESTRICTED);
    }
    fs::canonicalize(joined).map_err(|_| MISSING)
}

// Verify both pointers. A .git file alone can be supplied by any directory.
fn linked(project: &Path, checkout: &Path) -> ResultOf<PathBuf> {
    let dot = checkout.join(".git");
    let pointer = read_metadata(&dot, 32768)?;
    let git = metadata_path(
        checkout,
        pointer.strip_prefix("gitdir: ").ok_or(RESTRICTED)?,
    )?;
    let links = git.parent().ok_or(RESTRICTED)?;
    let common = links.parent().ok_or(RESTRICTED)?;
    let main = common.parent().ok_or(RESTRICTED)?;
    if links.file_name().is_none_or(|v| v != "worktrees")
        || common.file_name().is_none_or(|v| v != ".git")
        || !main.starts_with(project)
        || !git.is_dir()
        || !common.join("objects").is_dir()
        || metadata_path(&git, &read_metadata(&git.join("commondir"), 32768)?)? != common
        || metadata_path(&git, &read_metadata(&git.join("gitdir"), 32768)?)? != dot
    {
        return Err(RESTRICTED);
    }
    Ok(git)
}

fn external(project: &Path, folder: &Path, requested: &str) -> ResultOf<Value> {
    let git = linked(project, folder)?;
    let common = git.parent().and_then(Path::parent).ok_or(RESTRICTED)?;
    let head = read_metadata(&git.join("HEAD"), 4096)?;
    let (branch, oid) = if let Some(reference) = head.strip_prefix("ref: refs/heads/") {
        if reference.is_empty()
            || reference.contains(['\\', ':'])
            || reference.chars().any(char::is_control)
            || reference
                .split('/')
                .any(|s| s.is_empty() || matches!(s, "." | ".."))
        {
            return Err(RESTRICTED);
        }
        let name = format!("refs/heads/{reference}");
        let file = common.join(&name);
        let oid = if file.try_exists().map_err(|_| MISSING)? {
            let parent = directory(file.parent().ok_or(RESTRICTED)?)?;
            if !parent.starts_with(common) {
                return Err(RESTRICTED);
            }
            read_metadata(&file, 128)?
        } else {
            read_metadata(&common.join("packed-refs"), 8 * 1024 * 1024)?
                .lines()
                .filter_map(|line| line.split_once(' '))
                .find_map(|(oid, key)| (key == name).then(|| oid.to_owned()))
                .ok_or(MISSING)?
        };
        (reference.to_owned(), oid)
    } else if is_git_oid(&head) {
        (head[..8].to_owned(), head)
    } else {
        return Err(MISSING);
    };
    if !is_git_oid(&oid) {
        return Err(MISSING);
    }
    let mut worktree = json!({"path":requested,"branch":branch,"base":branch,
        "baseOid":oid,"externalWorktree":true});
    let repo = common.parent().ok_or(RESTRICTED)?;
    if repo != project {
        let relative = repo.strip_prefix(project).map_err(|_| RESTRICTED)?;
        worktree["repo"] = json!(repo_path(project, relative)?);
    }
    Ok(worktree)
}

fn repo_path(project: &Path, relative: &Path) -> ResultOf<String> {
    let path = project.join(relative);
    let text = path.to_str().ok_or(INVALID)?;
    #[cfg(windows)]
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    Ok(text.to_owned())
}

fn resolve(index: &Value, project: &str, requested: &str) -> ResultOf<Value> {
    let owner = directory(Path::new(project))?;
    let folder = directory(Path::new(requested))?;
    let mut found = false;
    let mut best = None;
    for row in index["sessions"].as_array().ok_or(FAILED)? {
        let source = &row["worktree"];
        if row["prepared"] == true
            || source["path"].as_str().is_none_or(|path| {
                path_key(path, HOST_IS_WINDOWS) != path_key(requested, HOST_IS_WINDOWS)
            })
        {
            continue;
        }
        found = true;
        if !["projectPath", "projectOwner"].iter().any(|key| {
            row[*key].as_str().is_some_and(|path| {
                path_key(path, HOST_IS_WINDOWS) == path_key(project, HOST_IS_WINDOWS)
            })
        }) {
            continue;
        }
        best = Some(source);
        if row["archivedAt"].is_null() {
            break;
        }
    }
    let Some(source) = best else {
        return if found {
            Err(RESTRICTED)
        } else {
            external(&owner, &folder, requested)
        };
    };
    let record = parse_worktree(Some(source)).ok_or(MISSING)?;
    if record.removed.is_some() || record.path.is_empty() {
        return Err(MISSING);
    }
    if record.pending || source["setupFailed"] == true {
        return Err("worktree_not_ready");
    }
    if let Some(cwd) = &record.cwd
        && !directory(Path::new(cwd))?.starts_with(&folder)
    {
        return Err(RESTRICTED);
    }
    if let Some(repos) = source["repositories"].as_array() {
        for repo in repos {
            let child = directory(Path::new(repo["path"].as_str().ok_or(MISSING)?))?;
            let root = directory(Path::new(repo["repo"].as_str().ok_or(MISSING)?))?;
            if !child.starts_with(&folder) || !root.starts_with(&owner) {
                return Err(RESTRICTED);
            }
            linked(&root, &child)?;
        }
    } else {
        linked(&owner, &folder)?;
    }
    Ok(source.clone())
}

impl Management {
    pub fn existing_worktree_cwd(
        &self,
        profile: &Path,
        project: &str,
        requested: &str,
    ) -> ResultOf<PathBuf> {
        let store = Index::sessions(profile)?;
        let checkout = resolve(&store.value, project, requested)?;
        Ok(PathBuf::from(checkout["cwd"].as_str().unwrap_or(requested)))
    }

    pub fn create_in_existing_worktree(
        &self,
        profile: &Path,
        data: &Value,
        projects: &Handles,
        sessions: &Handles,
        requested: &str,
        expected_cwd: &Path,
        now: u64,
    ) -> ResultOf<Value> {
        let project = data["projectPath"].as_str().ok_or(INVALID)?;
        if data.get("parentHandle").is_some() || !projects.iter().any(|(p, _)| p == project) {
            return Err(RESTRICTED);
        }
        let mut store = Index::sessions(profile)?;
        let checkout = resolve(&store.value, project, requested)?;
        if expected_cwd != Path::new(checkout["cwd"].as_str().unwrap_or(requested)) {
            return Err("conflict");
        }
        let records = parse_sessions_file(&store.value)?;
        let owners = parse_projects_file(&Index::projects(profile)?.value, HOST_IS_WINDOWS)?;
        let directory = Directory::load(profile, &records, &owners.projects)?;
        local::create_local(
            self,
            profile,
            &directory,
            &owners.projects,
            &mut store,
            data,
            projects,
            sessions,
            None,
            Some(&checkout),
            None,
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reuses_a_checkout_after_checking_its_repository_and_backlink() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("project");
        let checkout = temp.path().join("checkout");
        let git = repo.join(".git/worktrees/feature");
        fs::create_dir_all(&git).unwrap();
        fs::create_dir_all(repo.join(".git/objects")).unwrap();
        fs::create_dir_all(&checkout).unwrap();
        fs::write(checkout.join(".git"), format!("gitdir: {}", git.display())).unwrap();
        fs::write(git.join("commondir"), "../..").unwrap();
        fs::write(git.join("gitdir"), repo.join(".git").to_str().unwrap()).unwrap();
        fs::write(git.join("HEAD"), "b".repeat(40)).unwrap();
        let empty = json!({"sessions":[]});
        let project = repo.to_str().unwrap();
        let requested = checkout.to_str().unwrap();
        assert!(resolve(&empty, project, requested).is_err());
        fs::write(git.join("gitdir"), checkout.join(".git").to_str().unwrap()).unwrap();
        let external = resolve(&empty, project, requested).unwrap();
        assert_eq!(external["externalWorktree"], true);
        assert_eq!(external["branch"], "bbbbbbbb");
        assert!(external.get("pending").is_none());
        let indexed = json!({"sessions":[{"projectPath":project,"worktree":external}]});
        assert_eq!(resolve(&indexed, project, requested).unwrap(), external);
        let mut removed = indexed.clone();
        removed["sessions"][0]["worktree"]["removed"] = json!("branch");
        assert_eq!(resolve(&removed, project, requested), Err(MISSING));
        assert!(
            resolve(
                &indexed,
                project,
                repo.join("..").join("checkout").to_str().unwrap()
            )
            .is_err()
        );
    }
}
