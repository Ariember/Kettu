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
    projects: std::collections::HashSet<String>,
    sessions: HashMap<String, (String, String)>,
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

impl Directory {
    pub(super) fn from_catalog(catalog: &Value, resume: &Resume) -> Self {
        let mut dir = Self::default();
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
            if row["scratch"] == true
                || !row["archivedAt"].is_null()
                || !dir.projects.contains(base)
            {
                continue;
            }
            let project = if let Some(tree) = row.get("worktree") {
                let Some(path) = tree["path"].as_str().filter(|p| safe_path(p)) else {
                    continue;
                };
                if tree["state"] != "ready" {
                    continue;
                }
                let cwd = match tree.get("cwd") {
                    None => path,
                    Some(Value::String(s)) if safe_path(s) && Path::new(s).starts_with(path) => s,
                    _ => continue,
                };
                if cwd != path
                    && !std::fs::canonicalize(cwd)
                        .ok()
                        .zip(std::fs::canonicalize(path).ok())
                        .is_some_and(|(dir, root)| dir.starts_with(root))
                {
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
}

pub(super) struct Workspace {
    pub directory: Directory,
    pub git: Git,
    pub terminals: Arc<Mutex<Terminals>>,
}

impl Workspace {
    pub fn new(tx: &Sender<Event>, terminals: Arc<Mutex<Terminals>>) -> Self {
        Self {
            directory: Directory::default(),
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
                inbox.during_git(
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
                        } = &cmd.request else {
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
                            })).ok();
                        }
                        if *service != "terminal" {
                            return None;
                        }
                        let data = other;
                        if *token == 0
                            || !matches!(
                                data["action"].as_str(),
                                Some("input" | "resize" | "scroll" | "clear" | "search" | "rename")
                            )
                            || !data["terminal"].as_str()?.starts_with("native-")
                        {
                            return None;
                        }
                        let scope = directory.scope(cmd.id, data["project"].as_str()?, false)?;
                        let mut frame = json!({
                            "op":"service","v":VERSION,"id":cmd.id,"service":"terminal","token":token
                        });
                        match terminals.lock().ok()?.handle(profile, settings, &scope, data) {
                            Ok(value) => frame["data"] = value,
                            Err(reason) => frame["error"] = json!(reason),
                        }
                        serde_json::from_value(frame).ok()
                    },
                )
            }
            "terminal" => self
                .terminals
                .lock()
                .map_err(|_| "session_closed")?
                .handle(profile, settings, &scope, data),
            "files" if data.get("root").is_none() => {
                files::files(Path::new(project), data).map_err(|_| "needs_host")
            }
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
