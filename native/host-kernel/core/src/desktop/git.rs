//! Local Git operations bound to the repository and entries shown in a desktop row.
mod advanced;
mod command;
mod diff;
mod discussions;
mod drafts;
mod failure;
mod history;
mod pr;
mod preferences;
mod references;
mod repositories;
pub(super) use repositories::project_repositories;
mod selected;
mod stash;
mod status;
mod switch;
mod sync;
#[cfg(test)]
mod tests;
mod view;
mod workspace;
pub(super) fn valid_branch_template(value: &str) -> bool {
    preferences::valid_template(value)
}

pub(super) const DEFAULT_TEMPLATE: &str = workspace::DEFAULT_BRANCH_TEMPLATE;

use command::run;
use failure::Failure;
use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;
use view::View;

fn safe_text(text: &str) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        && redact(text) == text
}

fn redact(text: &str) -> String {
    super::files::redact_log_text(text)
}

fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn fields(data: &Value, required: &[&str], optional: &[&str]) -> Result<(), &'static str> {
    exact_fields(data, &["action", "project", "version"], required, optional)
}

fn exact_fields(
    data: &Value,
    base: &[&str],
    required: &[&str],
    optional: &[&str],
) -> Result<(), &'static str> {
    let map = data.as_object().ok_or(INVALID)?;
    if base.iter().chain(required).all(|&k| map.contains_key(k))
        && map.keys().all(|k| {
            [base, required, optional]
                .iter()
                .any(|set| set.contains(&k.as_str()))
        })
    {
        Ok(())
    } else {
        Err(INVALID)
    }
}

const INVALID: &str = "invalid_request";
const RESTRICTED: &str = "operation_restricted";
const HOST: &str = "needs_host";
type Emit = Arc<dyn Fn(usize, Value) + Send + Sync>;

struct Watch {
    _watcher: RecommendedWatcher,
    id: usize,
    project: String,
    version: u32,
}

fn relevant(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    let mut parts = relative.iter().filter_map(|v| v.to_str());
    match parts.next() {
        Some(".git") => match parts.next() {
            Some("objects" | "logs" | "hooks" | "modules" | "lfs") => false,
            _ => !path.extension().is_some_and(|ext| ext == "lock"),
        },
        Some("node_modules" | "target" | ".cache") => false,
        _ => true,
    }
}

fn has_ancestor_git_marker(root: &Path) -> bool {
    let mut cur = root.parent();
    for _ in 0..64 {
        let Some(dir) = cur else {
            break;
        };
        if dir.join(".git").exists() {
            return true;
        }
        cur = dir.parent().filter(|p| *p != dir);
    }
    false
}

impl Watch {
    fn start(
        root: &Path,
        id: usize,
        version: u32,
        workspace: bool,
        emit: Emit,
    ) -> Result<Self, &'static str> {
        let project = root.to_str().ok_or(HOST)?.to_owned();
        let base = root.to_owned();
        let (tx, rx) = mpsc::sync_channel(1);
        let mut watcher = RecommendedWatcher::new(
            move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event
                    && (matches!(event.kind, EventKind::Access(_))
                        || (!event.need_rescan()
                            && !event.paths.is_empty()
                            && !event.paths.iter().any(|p| relevant(&base, p))))
                {
                    return;
                }
                let _ = tx.try_send(());
            },
            Config::default(),
        )
        .map_err(|_| HOST)?;
        watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(|_| HOST)?;
        let dot_git = root.join(".git");
        if dot_git.is_file() {
            let dir = run(root, &["rev-parse", "--absolute-git-dir"])?;
            let git = Path::new(dir.trim_end());
            if !git.is_absolute() {
                return Err(HOST);
            }
            watcher
                .watch(git, RecursiveMode::Recursive)
                .map_err(|_| HOST)?;
        } else if !dot_git.is_dir()
            && has_ancestor_git_marker(root)
            && let Ok(dir) = run(root, &["rev-parse", "--absolute-git-dir"])
        {
            let git = Path::new(dir.trim_end());
            if git.is_absolute() {
                let _ = watcher.watch(git, RecursiveMode::Recursive);
            }
        }
        let message = if workspace {
            json!({"action":"workspaceChanged","project":project})
        } else {
            json!({"action":"changed","project":project,"version":version})
        };
        std::thread::Builder::new()
            .name("kettu-git-changes".into())
            .spawn(move || {
                // One invalidation retires this view. A refresh installs the next watcher.
                if rx.recv().is_ok() {
                    std::thread::sleep(Duration::from_millis(120));
                    while let Ok(()) = rx.try_recv() {}
                    if !matches!(rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)) {
                        emit(id, message);
                    }
                }
            })
            .map_err(|_| HOST)?;
        Ok(Self {
            _watcher: watcher,
            id,
            project,
            version,
        })
    }
}

#[derive(Debug)]
struct WritePlan {
    args: Vec<String>,
    stdin: Option<Vec<u8>>,
}

fn writable(status: &Value, allow_blocked: bool) -> bool {
    status["kind"] == "repo"
        && status["workspacePrefix"].is_null()
        && (allow_blocked || (status["operation"].is_null() && status["conflicts"] == 0))
}

pub struct Git {
    emit: Emit,
    view: Option<View>,
    workspace: Option<Watch>,
    failure: Option<Failure>,
    references: references::References,
    draft: Option<Value>,
}

impl Git {
    pub fn new(emit: impl Fn(usize, Value) + Send + Sync + 'static) -> Self {
        Self {
            emit: Arc::new(emit),
            view: None,
            workspace: None,
            failure: None,
            references: references::References::default(),
            draft: None,
        }
    }

    pub fn detach(&mut self, id: usize) {
        if self.view.as_ref().is_some_and(|v| v.watch.id == id) {
            self.view = None;
            self.draft = None;
        }
        if self.failure.as_ref().is_some_and(|log| log.id == id) {
            self.failure = None;
        }
        if self.workspace.as_ref().is_some_and(|w| w.id == id) {
            self.workspace = None
        }
    }

    pub fn resume(&self) -> Option<Value> {
        let mut seed = json!({});
        if let Some(view) = &self.view {
            seed["view"] = view.resume();
        }
        if let Some(watch) = &self.workspace {
            seed["workspace"] = json!({"id":watch.id,"project":watch.project});
        }
        if let Some(draft) = &self.draft {
            seed["draft"] = draft.clone();
        }
        (self.workspace.is_some() || self.view.is_some()).then_some(seed)
    }

    fn invalidate(&mut self) {
        if let Some(view) = self.view.take() {
            let watch = view.watch;
            (self.emit)(
                watch.id,
                json!({"action":"changed","project":watch.project,"version":watch.version}),
            );
        }
    }

    fn workspace_switch(&mut self, root: &Path, data: &Value) -> Result<Value, &'static str> {
        switch::validate_workspace_switch_request(data)?;
        let failed = || json!({"ok":false,"kind":"failed","suggestWorktree":false});
        let fresh = status::status(root)?;
        if !writable(&fresh, false) {
            return Ok(failed());
        }
        let plan = switch::prepare(root, data, &fresh, None)?;
        let write = command::prepare_write(root, plan)?;
        let affected = self
            .view
            .as_ref()
            .is_some_and(|v| v.watch.project == data["project"]);
        let result = write.execute_logged();
        if affected {
            self.invalidate();
        }
        if let Err(log) = result {
            let local = failure::conflict(&log).is_some();
            let exists = !local && log.to_ascii_lowercase().contains("already exists");
            let kind = if local {
                "localChanges"
            } else if exists {
                "exists"
            } else {
                "failed"
            };
            let dirty = ["tracked", "untracked", "conflicts"]
                .into_iter()
                .any(|k| fresh[k].as_u64().is_some_and(|n| n > 0));
            return Ok(json!({"ok":false,"kind":kind,"suggestWorktree":local||dirty}));
        }
        // The switch may have landed even if reading its result fails. Never replay it.
        let after = status::status(root).map_err(|_| "request_failed")?;
        if after["kind"] != "repo" {
            return Err("request_failed");
        }
        let uncommitted = after["tracked"]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(after["untracked"].as_u64().unwrap_or(0))
            .saturating_add(after["conflicts"].as_u64().unwrap_or(0));
        Ok(
            json!({"ok":true,"branch":after["branch"],"oid":after["oid"],
            "detached":after["detached"],"uncommitted":uncommitted}),
        )
    }

    pub fn handle(
        &mut self,
        profile: &Path,
        root: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> Result<Value, &'static str> {
        self.handle_scoped(profile, root, root, id, token, data)
    }

    pub fn handle_scoped(
        &mut self,
        profile: &Path,
        base: &Path,
        root: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let action = data["action"].as_str().ok_or(INVALID)?;
        if data["project"].as_str() != root.to_str()
            || !root.is_absolute()
            || !base.is_absolute()
            || token == 0
        {
            return Err(INVALID);
        }
        self.draft = None;
        let base_fields = &["action", "project"];
        match action {
            "workspace" => {
                exact_fields(data, base_fields, &[], &[])?;
                let watch = Watch::start(root, id, token, true, self.emit.clone())?;
                let result = workspace::workspace(root, profile)?;
                self.workspace = Some(watch);
                return Ok(result);
            }
            "workspaceBranches" => {
                exact_fields(data, base_fields, &[], &["repo"])?;
                if let Some(repo) = data.get("repo") {
                    let repo_str = repo.as_str().ok_or(INVALID)?;
                    repositories::authorize_workspace_repo(profile, root, repo_str)?;
                    return workspace::branches(Path::new(repo_str));
                }
                return workspace::branches(root);
            }
            "workspaceSwitch" => return self.workspace_switch(root, data),
            "workspaceTemplate" => {
                exact_fields(data, base_fields, &["branchTemplate"], &[])?;
                return preferences::template(profile, root, data);
            }
            "avatarUrl" => return self.references.avatar(root, data, None),
            "searchReferences" => return self.search(profile, base, root, id, token, data),
            "status" => {
                exact_fields(data, base_fields, &[], &[])?;
                self.view = None;
                if self
                    .failure
                    .as_ref()
                    .is_some_and(|s| s.id != id || s.project != root)
                {
                    self.failure = None;
                }
                let watch = Watch::start(root, id, token, false, self.emit.clone())?;
                let view = View::new(watch, root)?;
                let result = view.main.status.clone();
                self.view = Some(view);
                return Ok(result);
            }
            _ => {}
        }
        let view = self
            .view
            .as_mut()
            .filter(|view| {
                view.watch.id == id
                    && view.watch.project == data["project"]
                    && view.watch.version == data["version"]
            })
            .ok_or(INVALID)?;
        match action {
            "repositories" | "rescanRepositories" | "deepScanRepositories" | "addRepository" => {
                let result = view.repos.handle(
                    profile,
                    base,
                    root,
                    &view.main.status,
                    data,
                    |progress| (self.emit)(id, progress),
                )?;
                let payload = if matches!(action, "deepScanRepositories" | "addRepository") {
                    &result["repositories"]
                } else {
                    &result
                };
                if let Some(entries) = payload["repositories"].as_array() {
                    if view
                        .active
                        .as_ref()
                        .is_some_and(|s| !entries.iter().any(|e| e["handle"] == s.handle))
                    {
                        view.active = None;
                    }
                    view.entries = payload["repositories"].clone();
                }
                return Ok(result);
            }
            "cancelDeepScan" => {
                fields(data, &[], &["scanId"])?;
                if data
                    .get("scanId")
                    .is_some_and(|s| !s.as_str().is_some_and(valid_scan_id))
                {
                    return Err(INVALID);
                }
                if base != root {
                    return Err(RESTRICTED);
                }
                return Ok(json!({"cancelled":false}));
            }
            "subrepoStatus" => {
                fields(data, &["handle"], &[])?;
                return view.subrepo(
                    profile,
                    base,
                    root,
                    data["handle"].as_str().ok_or(INVALID)?,
                    self.emit.clone(),
                );
            }
            _ => {}
        }
        let handle = match data.get("handle") {
            None | Some(Value::Null) => None,
            Some(Value::String(handle)) => Some(handle.as_str()),
            _ => return Err(INVALID),
        };
        if handle.is_none() && matches!(action, "subrepoDetails" | "subrepoDiff") {
            return Err(INVALID);
        }
        let repo = view.target(profile, base, root, handle)?;
        let mut request;
        let data = if data.get("handle").is_some() {
            request = data.clone();
            request.as_object_mut().ok_or(INVALID)?.remove("handle");
            request["project"] = json!(repo.root);
            request["action"] = json!(match action {
                "subrepoDetails" => "details",
                "subrepoDiff" => "diff",
                a => a,
            });
            &request
        } else {
            data
        };
        let path = &repo.root;
        let repo_root = &repo.repo_root;
        let is_subfolder = !repo.status["workspacePrefix"].is_null();

        let result = match action {
            "branches" | "stashes" => return repo.list(action, data),
            "details" | "subrepoDetails" | "graph" | "incoming" => {
                if repo.status["kind"] != "repo" {
                    return Err(INVALID);
                }
                return repo.history.read(repo_root, &repo.status, data);
            }
            "cancelGraph" => {
                fields(data, &["requestId"], &[])?;
                if !data["requestId"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && s.encode_utf16().count() <= 128)
                {
                    return Err(INVALID);
                }
                return Ok(json!({"cancelled":false}));
            }
            "commitAvatar" => {
                return self
                    .references
                    .avatar(repo_root, data, Some(&repo.history.avatars));
            }
            "failureLog" => return Failure::page(self.failure.as_ref(), id, root, path, data),
            "diff" | "subrepoDiff" | "setEncoding" => {
                let edit = action == "setEncoding";
                if edit {
                    fields(data, &["path", "encoding"], &["oid"])?;
                } else {
                    fields(data, &["path", "oid"], &[])?;
                }
                let (file, oid) = repo.file(data)?;
                let name = data["path"].as_str().ok_or(INVALID)?;
                let store = preferences::EncodingStore::open(
                    profile,
                    base,
                    root,
                    path,
                    name,
                    repo.status["workspacePrefix"].as_str(),
                )?;
                if !edit {
                    return diff::preview(repo_root, file, oid, store.choice());
                }
                let enc = match &data["encoding"] {
                    Value::Null => None,
                    Value::String(s) if diff::valid_encoding(s) => Some(s.as_str()),
                    _ => return Err(INVALID),
                };
                let insisted =
                    enc.is_some_and(|encoding| diff::insisted(repo_root, name, encoding));
                return store.set(enc, insisted);
            }
            "pushTags" => {
                repo.remote_config.verify(repo_root)?;
                return sync::push_tags(repo_root, data, &repo.status, repo.branches.as_ref());
            }
            "commitMessage" | "prDraft" => {
                if is_subfolder {
                    return Err(HOST);
                }
                if action == "prDraft"
                    && !repo.pr.allows_base(data["base"].as_str().ok_or(INVALID)?)
                {
                    return Err(RESTRICTED);
                }
                let mut context = drafts::context(path, &repo.status, data)?;
                drafts::sanitize(&mut context);
                // Only generation belongs to the configured agent. This private
                // seed is bound to the exact request and never sent to the UI.
                let draft = json!({"action":action,"token":token,"root":path,"paths":data["paths"],"base":data["base"],"context":context});
                if serde_json::to_vec(&draft).is_ok_and(|buf| buf.len() <= 1024 * 1024) {
                    self.draft = Some(draft);
                }
                return Err(HOST);
            }
            "pr" | "mergeOptions" => return repo.pr.handle(repo_root, &repo.status, data),
            "prDiscussions" | "replyPrDiscussion" | "resolvePrDiscussion" | "prFiles" => {
                if matches!(action, "replyPrDiscussion" | "resolvePrDiscussion") {
                    if is_subfolder {
                        return Err(HOST);
                    }
                    repo.verify_discussion_target()?;
                }
                return discussions::handle(repo_root, &repo.status, repo.pr.url(), data);
            }
            "mergePr" | "createPr" | "publishRepo" => {
                if is_subfolder {
                    return Err(HOST);
                }
                self.failure = None;
                repo.remote_config
                    .verify(path)
                    .and_then(|()| repo.pr.handle(path, &repo.status, data))
            }
            "commit" | "discard" | "switch" | "stashPush" | "stashApply" | "stashPop"
            | "stashDrop" | "fetch" | "pull" | "push" | "publishBranch" | "init" | "amend"
            | "createBranch" | "createTag" | "cherryPick" | "revert" | "continueOperation"
            | "abortOperation" => match repo.prepare(action, data) {
                Ok(write) => match write.execute_logged() {
                    Ok(()) => Ok(json!({"kind":"done"})),
                    Err(log) => {
                        self.failure = Failure::new(id, root, path, action, &log);
                        if matches!(action, "pull" | "switch")
                            && let Some(conflict) = failure::conflict(&log)
                        {
                            Ok(conflict)
                        } else if matches!(action, "cherryPick" | "revert" | "continueOperation") {
                            advanced::finish_failed(path, data, &log)
                        } else {
                            Err("request_failed")
                        }
                    }
                },
                Err(reason) => Err(reason),
            },
            _ => return Err(INVALID),
        };
        // There is no other writer on this worker. Retire the exact capability
        // on both success and failure, before the next queued request runs.
        if matches!(result, Err(HOST | INVALID)) {
            return result;
        }
        if result.is_ok() {
            self.failure = None;
        }
        if handle.is_some() {
            view.active = None;
            if result == Err(RESTRICTED) {
                (self.emit)(
                    id,
                    json!({"action":"subrepoChanged","project":root,"version":view.watch.version,"handle":handle}),
                );
            }
        } else if result == Err(RESTRICTED) {
            self.invalidate();
        } else {
            self.view = None;
        }
        result
    }

    fn search(
        &mut self,
        profile: &Path,
        base: &Path,
        root: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let mut authorized = Vec::new();
        if let Some(view) = self
            .view
            .as_ref()
            .filter(|v| v.watch.id == id && v.watch.project == data["project"])
        {
            if let Some(sub) = &view.active
                && data["handle"] == sub.handle
            {
                view.repos.resolve(profile, base, root, &sub.handle)?;
                authorized.push(sub.repo.status["remote"]["github"].clone());
            }
            authorized.push(view.main.status["remote"]["github"].clone());
            authorized.extend(view.repos.github_repos());
        }
        if !authorized.iter().any(Value::is_object) {
            let mut repos = repositories::Repositories::default();
            let status = status::status(root)?;
            authorized.push(status["remote"]["github"].clone());
            repos.handle(
                profile,
                base,
                root,
                &status,
                &json!({"action":"repositories","project":root,"version":token}),
                |_| {},
            )?;
            authorized.extend(repos.github_repos());
        }
        self.references.search(root, data, &authorized)
    }
}

fn valid_scan_id(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

// A cancellation can overtake its own read only. The broker still serializes
// requests that could change the row binding or transfer profile ownership.
#[derive(Default)]
pub struct Cancellation(Arc<std::sync::atomic::AtomicU8>);

impl Cancellation {
    pub fn cancel(&self) -> bool {
        use std::sync::atomic::Ordering;
        self.0
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn run(
        &self,
        data: &Value,
        read: impl FnOnce() -> Result<Value, &'static str>,
    ) -> Result<Value, &'static str> {
        let result = command::cancellable(self.0.clone(), read);
        if self.0.load(std::sync::atomic::Ordering::Acquire) == 1
            && data["action"] == "graph"
            && !matches!(result, Err(INVALID | RESTRICTED))
        {
            return Ok(
                json!({"commits":[],"headOid":null,"currentBranch":null,"detached":false,
                "hasMore":false,"nextSkip":data["skip"].as_u64().unwrap_or(0),"omitted":0,"cancelled":true}),
            );
        }
        result
    }

    pub fn matches(request: &Value, other: &Value) -> bool {
        if !request["version"]
            .as_u64()
            .is_some_and(|v| v > 0 && v <= u32::MAX as u64)
            || !request["project"].is_string()
            || request["version"] != other["version"]
            || request["project"] != other["project"]
            || request["handle"] != other["handle"]
        {
            return false;
        }
        match (request["action"].as_str(), other["action"].as_str()) {
            (Some("graph"), Some("cancelGraph")) => {
                request["requestId"]
                    .as_str()
                    .is_some_and(|v| !v.is_empty() && v.encode_utf16().count() <= 128)
                    && request["requestId"] == other["requestId"]
                    && fields(other, &["requestId"], &["handle"]).is_ok()
            }
            (Some("deepScanRepositories"), Some("cancelDeepScan")) => {
                fields(other, &[], &["scanId"]).is_ok()
                    && other.get("scanId").is_none_or(|id| {
                        id.as_str().is_some_and(valid_scan_id) && request.get("scanId") == Some(id)
                    })
            }
            _ => false,
        }
    }
}
