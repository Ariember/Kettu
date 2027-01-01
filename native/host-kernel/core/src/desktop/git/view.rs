//! A version belongs to a row and its workspace. Each repository under that
//! row has its own lists of visible revisions, files and confirmation tokens.

use super::{
    Emit, FAILED, INVALID, RESTRICTED, UNAVAILABLE, Watch, advanced, fields, history, pr,
    repositories, selected, stash, status, switch, sync, writable,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) struct View {
    pub watch: Watch,
    pub main: Repository,
    pub repos: repositories::Repositories,
    pub entries: Value,
    pub active: Option<Subrepo>,
}

pub(super) struct Subrepo {
    pub handle: String,
    pub repo: Repository,
    _watch: Watch,
}

pub(super) struct Repository {
    pub root: PathBuf,
    pub repo_root: PathBuf,
    canonical: PathBuf,
    canonical_repo: PathBuf,
    pub status: Value,
    discard_versions: selected::DiscardVersions,
    pub remote_config: status::RemoteConfig,
    pub branches: Option<Value>,
    pub stashes: Option<Value>,
    pub history: history::History,
    pub pr: pr::PullRequests,
}

impl View {
    pub(super) fn new(watch: Watch, root: &Path) -> Result<Self, &'static str> {
        let main = Repository::load(root, false)?;
        Ok(Self {
            watch,
            main,
            repos: Default::default(),
            entries: Value::Null,
            active: None,
        })
    }

    pub(super) fn resume(&self) -> Value {
        let watch = &self.watch;
        let mut seed = self.main.seed();
        seed["id"] = json!(watch.id);
        seed["project"] = json!(watch.project);
        seed["version"] = json!(watch.version);
        if self.entries.is_array() {
            seed["handles"] = self.repos.resume();
        }
        if let Some(sub) = &self.active {
            let mut active = sub.repo.seed();
            active["handle"] = json!(sub.handle);
            active["root"] = json!(sub.repo.root);
            seed["active"] = active;
        }
        seed
    }

    pub(super) fn subrepo(
        &mut self,
        profile: &Path,
        base: &Path,
        root: &Path,
        handle: &str,
        emit: Emit,
    ) -> Result<Value, &'static str> {
        let path = self.repos.resolve(profile, base, root, handle)?;
        let entry = self
            .entries
            .as_array()
            .and_then(|list| list.iter().find(|e| e["handle"] == handle))
            .ok_or(INVALID)?;
        self.active = None;
        let msg = json!({"action":"subrepoChanged","project":self.watch.project,"version":self.watch.version,"handle":handle});
        let watch = Watch::start(
            &path,
            self.watch.id,
            self.watch.version,
            false,
            std::sync::Arc::new(move |id, _| emit(id, msg.clone())),
        )?;
        let repo = Repository::load(&path, true)?;
        let mut result = repo.status.clone();
        if result["kind"] == "repo" {
            result["handle"] = json!(handle);
            result["location"] = entry["location"].clone();
            result["name"] = entry["name"].clone();
            self.active = Some(Subrepo {
                handle: handle.into(),
                repo,
                _watch: watch,
            });
        }
        Ok(result)
    }

    pub(super) fn target(
        &mut self,
        profile: &Path,
        base: &Path,
        root: &Path,
        handle: Option<&str>,
    ) -> Result<&mut Repository, &'static str> {
        self.main.verify_root(root)?;
        if let Some(handle) = handle {
            let active = self
                .active
                .as_mut()
                .filter(|s| s.handle == handle)
                .ok_or(INVALID)?;
            let path = self.repos.resolve(profile, base, root, handle)?;
            active.repo.verify_root(&path)?;
            Ok(&mut active.repo)
        } else {
            Ok(&mut self.main)
        }
    }
}

impl Repository {
    fn load(root: &Path, require_root_match: bool) -> Result<Self, &'static str> {
        let canonical = root.canonicalize().map_err(|err| {
            if matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) {
                UNAVAILABLE
            } else {
                FAILED
            }
        })?;
        let (mut status, remote_config, repo_root, porcelain) = status::snapshot_with_root(root)?;
        if require_root_match && status["kind"] == "repo" && !status["workspacePrefix"].is_null() {
            return Err(RESTRICTED);
        }
        let canonical_repo = repo_root.canonicalize().map_err(|_| FAILED)?;
        let discard_versions =
            selected::DiscardVersions::capture(&canonical_repo, &status, &porcelain)?;
        let mut history = history::History::default();
        if status["kind"] == "repo" {
            history.decorate(&repo_root, &mut status)?;
        }
        let repo = Self {
            root: root.into(),
            repo_root,
            canonical,
            canonical_repo,
            status,
            discard_versions,
            remote_config,
            branches: None,
            stashes: None,
            history,
            pr: Default::default(),
        };
        repo.verify_root(root)?;
        Ok(repo)
    }

    fn verify_root(&self, path: &Path) -> Result<(), &'static str> {
        if path != self.root
            || path.canonicalize().ok().as_ref() != Some(&self.canonical)
            || self.repo_root.canonicalize().ok().as_ref() != Some(&self.canonical_repo)
        {
            Err(RESTRICTED)
        } else {
            Ok(())
        }
    }

    pub(super) fn verify_discussion_target(&self) -> Result<(), &'static str> {
        self.verify_root(&self.root)?;
        let (fresh, remotes) = status::snapshot(&self.repo_root)?;
        if fresh["kind"] != "repo"
            || remotes != self.remote_config
            || ["remote", "branch", "oid"]
                .iter()
                .any(|&key| fresh[key] != self.status[key])
        {
            return Err(RESTRICTED);
        }
        Ok(())
    }

    fn seed(&self) -> Value {
        let status = &self.status;
        let mut seed = json!({"kind":status["kind"],"branch":status["branch"],"oid":status["oid"],
            "operation":status["operation"],"files":status["files"]});
        if let Some(list) = &self.branches {
            seed["branches"] = list["branches"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|b| b["selectable"] == true)
                .map(|b| b["name"].clone())
                .collect();
            seed["remotes"] = list["remotes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|r| r["name"].clone())
                .collect();
        }
        if let Some(list) = &self.stashes {
            seed["stashes"] = list["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| json!([s["ref"], s["oid"]]))
                .collect();
        }
        if let Some(create) = self.pr.resume() {
            seed["createPr"] = create;
        }
        if let Some(open) = self.pr.open_pr() {
            seed["openPr"] = open;
        }
        if let Some(revision) = &self.history.revision {
            seed["revision"] = revision["oid"].clone();
        }
        if !self.history.graph_oids.is_empty() {
            seed["graphOids"] = json!(self.history.graph_oids);
        }
        seed
    }

    pub(super) fn file(&self, data: &Value) -> Result<(&Value, Option<&str>), &'static str> {
        let source = if data["oid"].is_null() {
            &self.status
        } else {
            self.history
                .revision
                .as_ref()
                .filter(|v| v["oid"] == data["oid"])
                .ok_or(INVALID)?
        };
        let file = source["files"]
            .as_array()
            .and_then(|files| files.iter().find(|file| file["path"] == data["path"]))
            .ok_or(INVALID)?;
        Ok((
            file,
            if data["oid"].is_null() {
                None
            } else {
                source["oid"].as_str()
            },
        ))
    }

    pub(super) fn prepare(
        &self,
        action: &str,
        data: &Value,
    ) -> Result<selected::Prepared, &'static str> {
        let old = &self.status;
        let root = &self.root;
        let target_root = if action == "init" {
            &self.root
        } else {
            &self.repo_root
        };
        let allow_blocked = matches!(
            action,
            "stashDrop" | "fetch" | "continueOperation" | "abortOperation"
        );
        let allowed = |s: &Value| {
            if action == "init" {
                s["kind"] == "empty"
            } else {
                writable(s, allow_blocked)
            }
        };
        if !allowed(old) {
            return Err(RESTRICTED);
        }
        let (fresh, remotes) = status::snapshot(root)?;
        if !allowed(&fresh)
            || (matches!(action, "fetch" | "pull" | "push" | "publishBranch")
                && remotes != self.remote_config)
            || ["oid", "branch", "detached", "workspacePrefix"]
                .iter()
                .any(|&k| old[k] != fresh[k])
        {
            return Err(RESTRICTED);
        }
        use selected::ExecutionPlan;
        let plan =
            match action {
                "commit" | "discard" => {
                    selected::prepare(target_root, data, old, &fresh, &self.discard_versions)?
                }
                "switch" => ExecutionPlan::Single(switch::prepare(
                    target_root,
                    data,
                    &fresh,
                    self.branches.as_ref(),
                )?),
                "stashPush" | "stashApply" | "stashPop" | "stashDrop" => ExecutionPlan::Single(
                    stash::prepare(target_root, data, old, &fresh, self.stashes.as_ref())?,
                ),
                "fetch" | "pull" | "push" | "publishBranch" => ExecutionPlan::Single(
                    sync::prepare(target_root, data, old, &fresh, self.branches.as_ref())?,
                ),
                "init" | "amend" | "createBranch" | "createTag" | "cherryPick" | "revert"
                | "continueOperation" | "abortOperation" => {
                    advanced::prepare(target_root, data, old, &fresh)?
                }
                _ => return Err(INVALID),
            };
        plan.preflight(target_root)
    }

    pub(super) fn list(
        &mut self,
        profile: &Path,
        action: &str,
        data: &Value,
    ) -> Result<Value, &'static str> {
        fields(data, &[], &[])?;
        if self.status["kind"] != "repo" {
            return Err(INVALID);
        }
        if action == "branches" {
            let list = switch::branches_for_profile(&self.repo_root, Some(profile))?;
            self.branches = Some(list.clone());
            Ok(list)
        } else {
            let list = stash::list(&self.repo_root)?;
            self.stashes = Some(list.clone());
            Ok(list)
        }
    }
}
