use super::*;
use kettu_host_core::desktop::{
    git::{Cancellation, Git},
    terminal::{Scope, Terminals},
};
use std::sync::{Arc, Mutex};

fn updates(
    tx: &Sender<Event>,
    service: &'static str,
) -> impl Fn(usize, Value) + Send + Sync + 'static {
    let tx = tx.clone();
    move |id, data| {
        if let Ok(response) = serde_json::from_value(
            json!({"v":VERSION,"op":"service","id":id,"service":service,"token":0,"data":data}),
        ) {
            let _ = emit(&tx, response);
        }
    }
}

#[derive(Default)]
pub(super) struct Directory {
    catalog_loaded: bool,
    projects: std::collections::HashSet<String>,
    sessions: HashMap<String, (String, String)>,
    archived_sessions: std::collections::HashSet<String>,
    unavailable_sessions: std::collections::HashSet<String>,
    bound: HashMap<usize, String>,
}

fn safe_path(path: &str) -> bool {
    !path.starts_with(r"\\")
        && !path.starts_with("//")
        && !path.contains(char::is_control)
        && Path::new(path).is_absolute()
        && !Path::new(path)
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
}

fn normalize_workspace_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let body = if trimmed.is_empty() { path } else { trimmed };
    if cfg!(windows) {
        body.replace('\\', "/").to_lowercase()
    } else {
        body.to_owned()
    }
}

pub(super) fn same_workspace_path(a: &str, b: &str) -> bool {
    normalize_workspace_key(a) == normalize_workspace_key(b)
}

fn within_workspace_path(outer: &str, inner: &str) -> bool {
    let outer_key = normalize_workspace_key(outer);
    let inner_key = normalize_workspace_key(inner);
    if inner_key == outer_key {
        return true;
    }
    if outer_key.ends_with('/') {
        inner_key.starts_with(&outer_key)
    } else {
        inner_key.len() > outer_key.len()
            && inner_key.starts_with(&outer_key)
            && inner_key.as_bytes()[outer_key.len()] == b'/'
    }
}

fn is_bare_root(path: &str) -> bool {
    if cfg!(windows) {
        let trimmed = path.trim_end_matches(['\\', '/']);
        let bytes = trimmed.as_bytes();
        bytes.is_empty() || (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
    } else {
        path.trim_end_matches('/').is_empty()
    }
}

fn safe_worktree_path(path: &str) -> bool {
    safe_path(path) && !path.trim().is_empty() && !is_bare_root(path)
}

impl Directory {
    pub(super) fn tool_scope(&self, session: &str, resume: &Resume) -> ResultOf<Scope> {
        let (_, project) = self.sessions.get(session).ok_or("project_unavailable")?;
        let (id, _) = self
            .bound
            .iter()
            .find(|(id, key)| key.as_str() == session && resume.bound(**id) == Some(session))
            .ok_or("session_closed")?;
        self.scope(*id, project, false)
            .ok_or("operation_restricted")
    }

    pub(super) fn from_catalog(catalog: &Value, resume: &Resume) -> Self {
        let mut dir = Self {
            catalog_loaded: true,
            ..Self::default()
        };
        for row in catalog["projects"].as_array().into_iter().flatten() {
            if row["missing"] == false
                && let Some(path) = row["path"].as_str().filter(|p| safe_path(p))
            {
                dir.projects.insert(path.to_owned());
            }
        }
        for row in catalog["sessions"].as_array().into_iter().flatten() {
            let (Some(key), Some(base)) = (row["id"].as_str(), row["projectPath"].as_str()) else {
                continue;
            };
            if !row["archivedAt"].is_null() {
                dir.archived_sessions.insert(key.to_owned());
                continue;
            }
            if row["scratch"] == true || !dir.projects.contains(base) {
                dir.unavailable_sessions.insert(key.to_owned());
                continue;
            }
            let project = if let Some(tree) = row.get("worktree").filter(|v| !v.is_null()) {
                let Some(path) = tree["path"].as_str().filter(|p| safe_worktree_path(p)) else {
                    dir.unavailable_sessions.insert(key.to_owned());
                    continue;
                };
                if tree["state"] != "ready"
                    || !tree["branch"]
                        .as_str()
                        .is_some_and(|b| !b.trim().is_empty() && !b.chars().any(char::is_control))
                {
                    dir.unavailable_sessions.insert(key.to_owned());
                    continue;
                }
                let cwd = match tree.get("cwd") {
                    None | Some(Value::Null) => path,
                    Some(Value::String(s))
                        if safe_worktree_path(s) && within_workspace_path(path, s) =>
                    {
                        s
                    }
                    _ => {
                        dir.unavailable_sessions.insert(key.to_owned());
                        continue;
                    }
                };
                if !same_workspace_path(cwd, path)
                    && !std::fs::canonicalize(cwd)
                        .ok()
                        .zip(std::fs::canonicalize(path).ok())
                        .is_some_and(|(dir, root)| {
                            within_workspace_path(&root.to_string_lossy(), &dir.to_string_lossy())
                        })
                {
                    dir.unavailable_sessions.insert(key.to_owned());
                    continue;
                }
                cwd
            } else {
                base
            };
            dir.sessions
                .insert(key.to_owned(), (base.to_owned(), project.to_owned()));
        }
        for (id, row) in &resume.rows {
            if row["op"] == "open"
                && let (Ok(id), Some(key)) = (id.parse(), row["session"].as_str())
            {
                dir.bound.insert(id, key.to_owned());
            }
        }
        dir
    }

    pub(super) fn available_projects(&self, resume: &Resume) -> Vec<(String, String)> {
        resume
            .projects
            .iter()
            .filter(|(path, _)| self.projects.contains(path))
            .cloned()
            .collect()
    }

    fn scope(&self, id: usize, project: &str, main: bool) -> Option<Scope> {
        if !main && let Some(key) = self.bound.get(&id) {
            let (base, workspace) = self.sessions.get(key)?;
            if workspace != project {
                return None;
            }
            return Some(Scope {
                id,
                project: workspace.clone(),
                base: base.clone(),
                session: Some(key.clone()),
            });
        }
        self.projects.get(project)?;
        Some(Scope {
            id,
            project: project.into(),
            base: project.into(),
            session: None,
        })
    }

    fn terminal_input(
        &self,
        terminals: &Mutex<Terminals>,
        profile: &Path,
        settings: &Value,
        cmd: &CommandLine,
    ) -> Option<Response> {
        let Request::Service {
            service: "terminal",
            token,
            data,
        } = &cmd.request
        else {
            return None;
        };
        if *token == 0
            || !matches!(
                data["action"].as_str(),
                Some("input" | "resize" | "scroll" | "clear" | "search" | "rename")
            )
            || !data["terminal"].as_str()?.starts_with("native-")
        {
            return None;
        }
        let scope = self.scope(cmd.id, data["project"].as_str()?, false)?;
        let mut frame = json!({
            "op":"service","v":VERSION,"id":cmd.id,"service":"terminal","token":token
        });
        match terminals
            .lock()
            .ok()?
            .handle(profile, settings, &scope, data)
        {
            Ok(value) => frame["data"] = value,
            Err(reason) => frame["error"] = json!(reason),
        }
        serde_json::from_value(frame).ok()
    }

    fn files_scope(&self, id: usize, project: &str) -> ResultOf<Scope> {
        if project.starts_with("kettu-host:") {
            return Err("needs_host");
        }
        if project.is_empty() || project.len() > 32_768 || !safe_path(project) {
            return Err("invalid_path");
        }
        if let Some(key) = self.bound.get(&id) {
            if let Some((base, workspace)) = self.sessions.get(key) {
                if !same_workspace_path(workspace, project) {
                    return Err("project_unavailable");
                }
                return Ok(Scope {
                    id,
                    project: workspace.clone(),
                    base: base.clone(),
                    session: Some(key.clone()),
                });
            }
            if self.archived_sessions.contains(key) {
                return Err("session_closed");
            }
            if self.unavailable_sessions.contains(key) {
                return Err("project_unavailable");
            }
            return Err("needs_host");
        }
        if let Some(found) = self
            .projects
            .iter()
            .find(|registered| same_workspace_path(registered, project))
        {
            return Ok(Scope {
                id,
                project: found.clone(),
                base: found.clone(),
                session: None,
            });
        }
        if self.catalog_loaded {
            Err("project_unavailable")
        } else {
            Err("needs_host")
        }
    }
}

pub(super) struct Workspace {
    pub directory: Directory,
    pub files: files::Files,
    pub git: Git,
    pub terminals: Arc<Mutex<Terminals>>,
}

impl Workspace {
    pub fn new(tx: &Sender<Event>, terminals: Arc<Mutex<Terminals>>) -> Self {
        Self {
            directory: Directory::default(),
            files: files::Files::new(),
            git: Git::new(updates(tx, "git")),
            terminals,
        }
    }

    pub fn terminals(tx: &Sender<Event>) -> Arc<Mutex<Terminals>> {
        Arc::new(Mutex::new(Terminals::new(updates(tx, "terminal"))))
    }

    pub fn bind(&mut self, id: usize, session: Option<&str>) {
        if self.directory.bound.get(&id).map(String::as_str) != session {
            if self.directory.bound.contains_key(&id) {
                self.detach(id)
            } else {
                self.files.detach(id);
            }
            match session {
                Some(key) => {
                    self.directory.bound.insert(id, key.to_owned());
                }
                None => {
                    self.directory.bound.remove(&id);
                }
            }
        }
    }

    pub fn detach(&mut self, id: usize) {
        self.files.detach(id);
        self.git.detach(id);
        if let Ok(mut terminals) = self.terminals.lock() {
            terminals.detach(id)
        }
    }

    pub fn service(
        &mut self,
        profile: &Path,
        settings: &Value,
        id: usize,
        service: &str,
        token: u32,
        data: &Value,
        inbox: &mut Inbox,
    ) -> ResultOf<Value> {
        if service == "files" {
            if !data.is_object() {
                return Err("invalid_request");
            }
            let Some(project) = data.get("project").and_then(Value::as_str) else {
                return Err("invalid_request");
            };
            let scope = self.directory.files_scope(id, project)?;
            let mut handle = || {
                self.files.handle_scoped_with_session(
                    profile,
                    Path::new(&scope.base),
                    Path::new(&scope.project),
                    id,
                    scope.session.as_deref(),
                    data,
                )
            };
            if !self.terminals.lock().is_ok_and(|tabs| tabs.has_tabs()) {
                return handle();
            }
            return inbox.during_workspace_io(handle, |cmd| {
                self.directory
                    .terminal_input(&self.terminals, profile, settings, cmd)
            });
        }
        let project = data["project"].as_str().ok_or("needs_host")?;
        let main = service == "git"
            && matches!(
                data["action"].as_str(),
                Some("workspace" | "workspaceBranches" | "workspaceSwitch" | "workspaceTemplate")
            );
        let scope = self
            .directory
            .scope(id, project, main)
            .or_else(|| {
                if service == "git"
                    && matches!(
                        data["action"].as_str(),
                        Some("avatarUrl" | "searchReferences")
                    )
                {
                    self.directory.scope(id, project, true)
                } else {
                    None
                }
            })
            .ok_or("needs_host")?;
        match service {
            "git" => {
                let git = &mut self.git;
                let mut handle = || {
                    git.handle_scoped(
                        profile,
                        Path::new(&scope.base),
                        Path::new(project),
                        id,
                        token,
                        data,
                    )
                };
                let cancellable = matches!(
                    data["action"].as_str(),
                    Some("graph" | "deepScanRepositories")
                );
                if !cancellable && !self.terminals.lock().is_ok_and(|tabs| tabs.has_tabs()) {
                    return handle();
                }
                let directory = &self.directory;
                let terminals = &self.terminals;
                let cancellation = Cancellation::default();
                inbox.during_workspace_io(
                    || {
                        if cancellable {
                            cancellation.run(data, handle)
                        } else {
                            handle()
                        }
                    },
                    |cmd| {
                        let Request::Service {
                            service,
                            token,
                            data: other,
                        } = &cmd.request
                        else {
                            return None;
                        };
                        if *service == "git"
                            && *token != 0
                            && cmd.id == id
                            && cancellable
                            && Cancellation::matches(data, other)
                        {
                            let cancelled = cancellation.cancel();
                            return serde_json::from_value(json!({
                                "op":"service", "v":VERSION, "id":id, "service":"git",
                                "token":token, "data":{"cancelled":cancelled}
                            }))
                            .ok();
                        }
                        directory.terminal_input(terminals, profile, settings, cmd)
                    },
                )
            }
            "terminal" => self
                .terminals
                .lock()
                .map_err(|_| "session_closed")?
                .handle(profile, settings, &scope, data),
            _ => Err("needs_host"),
        }
    }

    pub fn invalidate(tx: &Sender<Event>, state: Value) {
        let emit = updates(tx, "git");
        for (name, action) in [("workspace", "workspaceChanged"), ("view", "changed")] {
            let item = &state[name];
            if let (Some(id), Some(project)) = (item["id"].as_u64(), item["project"].as_str()) {
                emit(
                    id as usize,
                    json!({"action":action,"project":project,"version":item["version"]}),
                )
            }
        }
    }
}

// While Node owns the directory it authorizes every operation against its
// current session. Only the original private request supplies input bytes.
pub(super) struct Bridge {
    profile: PathBuf,
    settings: Value,
    terminals: Arc<Mutex<Terminals>>,
    pending: Mutex<HashMap<(usize, u32), Value>>,
}

impl Bridge {
    pub fn new(profile: &Path, settings: Value, terminals: Arc<Mutex<Terminals>>) -> Self {
        Self {
            profile: profile.into(),
            settings,
            terminals,
            pending: Mutex::default(),
        }
    }

    pub fn remember(&self, command: &CommandLine) -> ResultOf<()> {
        match &command.request {
            Request::Service {
                service: "terminal",
                token,
                data,
            } if *token != 0
                && (data["action"] == "closeAll"
                    || data["terminal"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("native-"))) =>
            {
                let mut pending = self.pending.lock().map_err(|_| DISCONNECTED)?;
                if pending.insert((command.id, *token), data.clone()).is_some() {
                    return Err("Duplicate terminal token");
                }
            }
            Request::Detach { .. } => self
                .terminals
                .lock()
                .map_err(|_| DISCONNECTED)?
                .detach(command.id),
            _ => {}
        }
        Ok(())
    }

    pub fn receive(&self, response: &mut Response) -> ResultOf<()> {
        let Update::Service(frame) = &mut response.update else {
            return Ok(());
        };
        let Some((id, token, data, error)) = frame.terminal_parts() else {
            return Ok(());
        };
        if token == 0 {
            return Ok(());
        }
        let request = self
            .pending
            .lock()
            .map_err(|_| DISCONNECTED)?
            .remove(&(id, token));
        if error.is_some() {
            return Ok(());
        }
        if !matches!(
            data["action"].as_str(),
            Some("list" | "nativeTab" | "closeAll")
        ) {
            return Ok(());
        }
        let project = data["project"]
            .as_str()
            .ok_or("Invalid terminal workspace")?
            .to_owned();
        let session = match &data["session"] {
            Value::Null => None,
            Value::String(key) => Some(key.clone()),
            _ => return Err("Invalid terminal binding"),
        };
        let base = data
            .as_object_mut()
            .and_then(|o| o.remove("nativeBase"))
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| project.clone());
        let scope = Scope {
            id,
            project,
            base,
            session,
        };
        let mut terminals = self.terminals.lock().map_err(|_| DISCONNECTED)?;
        let result = match data["action"].as_str() {
            Some("list") => {
                terminals.merge_list(&scope, data);
                Ok(())
            }
            Some("closeAll") => {
                terminals.close_all(&scope, &request.ok_or("Missing terminal filter")?, data)
            }
            Some("nativeTab") => {
                let req = request.ok_or("Missing terminal operation")?;
                if req["terminal"] != data["terminal"] {
                    return Err("Mismatched terminal handle");
                }
                terminals
                    .handle(&self.profile, &self.settings, &scope, &req)
                    .map(|result| *data = result)
            }
            _ => unreachable!(),
        };
        if let Err(reason) = result {
            *error = Some(
                if reason == "needs_host" {
                    "operation_restricted"
                } else {
                    reason
                }
                .to_owned(),
            );
            *data = Value::Null;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn make_workspace(catalog: Value, resume: &Resume) -> (Workspace, Receiver<Event>) {
        let (tx, rx) = bounded(16);
        let mut ws = Workspace::new(&tx, Workspace::terminals(&tx));
        ws.directory = Directory::from_catalog(&catalog, resume);
        (ws, rx)
    }

    #[test]
    fn files_service_supports_multi_root_writes_and_never_replays_failed_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let primary = tmp.path().join("primary");
        let secondary = tmp.path().join("secondary");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(profile.join("state")).unwrap();
        fs::create_dir_all(&primary).unwrap();
        fs::create_dir_all(&secondary).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(primary.join("a.txt"), "one\n").unwrap();
        fs::write(secondary.join("b.txt"), "two\n").unwrap();
        fs::write(outside.join("c.txt"), "three\n").unwrap();

        fs::write(
            profile.join("state/projects.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "projects": [{
                    "path": primary,
                    "name": "Primary",
                    "folders": [secondary],
                    "addedAt": 100,
                    "lastOpenedAt": 100
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let catalog = json!({
            "projects": [{"path": primary, "name": "Primary", "missing": false}],
            "sessions": []
        });
        let resume = Resume::new(Some(&catalog));
        let (mut ws, _events) = make_workspace(catalog, &resume);
        let (_cmd_tx, cmd_rx) = bounded(4);
        let (resp_tx, _resp_rx) = bounded(4);
        let mut inbox = Inbox {
            requests: &cmd_rx,
            responses: &resp_tx,
            queued: VecDeque::new(),
        };

        // `roots` resolves multi-root folders natively.
        let roots = ws
            .service(
                &profile,
                &json!({}),
                0,
                "files",
                1,
                &json!({"action": "roots", "project": primary}),
                &mut inbox,
            )
            .unwrap();
        assert_eq!(roots["roots"].as_array().unwrap().len(), 2);

        // Reading and writing a secondary root works natively.
        let read = ws
            .service(
                &profile,
                &json!({}),
                0,
                "files",
                2,
                &json!({"action": "read", "project": primary, "root": secondary, "path": "b.txt", "editor": true}),
                &mut inbox,
            )
            .unwrap();
        assert_eq!(read["text"], "two\n");
        let ver = read["version"].as_str().unwrap().to_owned();

        let wrote = ws
            .service(
                &profile,
                &json!({}),
                0,
                "files",
                3,
                &json!({
                    "action": "write",
                    "project": primary,
                    "root": secondary,
                    "path": "b.txt",
                    "version": ver,
                    "text": "updated\n",
                    "editor": true,
                }),
                &mut inbox,
            )
            .unwrap();
        assert_eq!(wrote["size"], 8);
        assert_eq!(
            fs::read_to_string(secondary.join("b.txt")).unwrap(),
            "updated\n"
        );

        // Stale version returns terminal `conflict`, never `needs_host`.
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                0,
                "files",
                4,
                &json!({
                    "action": "write",
                    "project": primary,
                    "root": secondary,
                    "path": "b.txt",
                    "version": ver,
                    "text": "stale\n",
                    "editor": true,
                }),
                &mut inbox,
            ),
            Err("conflict")
        );

        // Unlisted root and path traversal return terminal errors, never `needs_host`.
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                0,
                "files",
                5,
                &json!({"action": "read", "project": primary, "root": outside, "path": "c.txt"}),
                &mut inbox,
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                0,
                "files",
                6,
                &json!({"action": "read", "project": primary, "path": "../outside/c.txt"}),
                &mut inbox,
            ),
            Err("invalid_path")
        );

        // Reveal is a local shell action. Reject a forged root before launching it.
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                0,
                "files",
                7,
                &json!({"action": "reveal", "project": primary, "root": outside, "path": "c.txt"}),
                &mut inbox,
            ),
            Err("operation_restricted")
        );
    }

    #[test]
    fn files_service_enforces_worktree_isolation_and_bound_session_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("profile");
        let main_proj = tmp.path().join("main");
        let extra = tmp.path().join("extra");
        let wt_root = tmp.path().join("wt-root");
        let wt_cwd = wt_root.join("sub");
        fs::create_dir_all(profile.join("state")).unwrap();
        fs::create_dir_all(&main_proj).unwrap();
        fs::create_dir_all(&extra).unwrap();
        fs::create_dir_all(&wt_cwd).unwrap();
        fs::write(main_proj.join("main.txt"), "main\n").unwrap();
        fs::write(extra.join("extra.txt"), "extra\n").unwrap();
        fs::write(wt_cwd.join("work.txt"), "work\n").unwrap();

        fs::write(
            profile.join("state/projects.json"),
            serde_json::to_vec(&json!({
                "version": 1,
                "projects": [{
                    "path": main_proj,
                    "name": "Main",
                    "folders": [extra],
                    "addedAt": 100,
                    "lastOpenedAt": 100
                }]
            }))
            .unwrap(),
        )
        .unwrap();

        let catalog = json!({
            "projects": [{"path": main_proj, "name": "Main", "missing": false}],
            "sessions": [
                {
                    "id": "s-wt",
                    "projectPath": main_proj,
                    "archivedAt": null,
                    "worktree": {
                        "path": wt_root,
                        "cwd": wt_cwd,
                        "branch": "feat/wt",
                        "state": "ready"
                    }
                },
                {
                    "id": "s-archived",
                    "projectPath": main_proj,
                    "archivedAt": 12345
                },
                {
                    "id": "s-not-ready",
                    "projectPath": main_proj,
                    "archivedAt": null,
                    "worktree": {
                        "path": wt_root,
                        "branch": "feat/creating",
                        "state": "creating"
                    }
                }
            ]
        });
        let resume = Resume::new(Some(&catalog));
        let (mut ws, _events) = make_workspace(catalog, &resume);
        ws.bind(1, Some("s-wt"));
        ws.bind(2, Some("s-archived"));
        ws.bind(3, Some("s-not-ready"));

        let (_cmd_tx, cmd_rx) = bounded(4);
        let (resp_tx, _resp_rx) = bounded(4);
        let mut inbox = Inbox {
            requests: &cmd_rx,
            responses: &resp_tx,
            queued: VecDeque::new(),
        };

        // Bound worktree row reads inside its worktree cwd.
        let read_wt = ws
            .service(
                &profile,
                &json!({}),
                1,
                "files",
                1,
                &json!({"action": "read", "project": wt_cwd, "path": "work.txt"}),
                &mut inbox,
            )
            .unwrap();
        assert_eq!(read_wt["text"], "work\n");

        // Worktree row cannot pivot to base project or its secondary folders via `root`.
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                1,
                "files",
                2,
                &json!({"action": "read", "project": wt_cwd, "root": main_proj, "path": "main.txt"}),
                &mut inbox,
            ),
            Err("operation_restricted")
        );
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                1,
                "files",
                3,
                &json!({"action": "read", "project": wt_cwd, "root": extra, "path": "extra.txt"}),
                &mut inbox,
            ),
            Err("operation_restricted")
        );

        // Worktree row requesting the main project directly is refused with `project_unavailable`.
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                1,
                "files",
                4,
                &json!({"action": "read", "project": main_proj, "path": "main.txt"}),
                &mut inbox,
            ),
            Err("project_unavailable")
        );

        // Archived and non-ready worktree rows are refused without waking Node.
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                2,
                "files",
                5,
                &json!({"action": "stat", "project": main_proj, "path": "main.txt"}),
                &mut inbox,
            ),
            Err("session_closed")
        );
        assert_eq!(
            ws.service(
                &profile,
                &json!({}),
                3,
                "files",
                6,
                &json!({"action": "stat", "project": main_proj, "path": "main.txt"}),
                &mut inbox,
            ),
            Err("project_unavailable")
        );
    }
}
