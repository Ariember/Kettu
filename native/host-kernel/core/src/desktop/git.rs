//! Read-only Git operations for the local desktop. A diff is authorized by
//! the exact list last shown in this row, never by a caller-supplied path alone.
mod command;
mod diff;
mod status;
mod workspace;

use command::run;
use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::Duration;

fn safe_text(text: &str) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        && super::files::redact_log_text(text) == text
}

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
        if root.join(".git").is_file() {
            let dir = run(root, &["rev-parse", "--absolute-git-dir"])?;
            let git = Path::new(dir.trim_end());
            if !git.is_absolute() {
                return Err(HOST);
            }
            watcher
                .watch(git, RecursiveMode::Recursive)
                .map_err(|_| HOST)?;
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

pub struct Git {
    emit: Emit,
    view: Option<(Watch, Value)>,
    workspace: Option<Watch>,
}

impl Git {
    pub fn new(emit: impl Fn(usize, Value) + Send + Sync + 'static) -> Self {
        Self {
            emit: Arc::new(emit),
            view: None,
            workspace: None,
        }
    }

    pub fn detach(&mut self, id: usize) {
        if self.view.as_ref().is_some_and(|(w, _)| w.id == id) {
            self.view = None
        }
        if self.workspace.as_ref().is_some_and(|w| w.id == id) {
            self.workspace = None
        }
    }

    pub fn resume(&self) -> Option<Value> {
        let mut seed = json!({});
        if let Some((watch, status)) = &self.view {
            seed["view"] = json!({"id":watch.id,"project":watch.project,"version":watch.version,
                "kind":status["kind"],"branch":status["branch"],"oid":status["oid"],
                "operation":status["operation"],"files":status["files"]});
        }
        if let Some(watch) = &self.workspace {
            seed["workspace"] = json!({"id":watch.id,"project":watch.project});
        }
        (self.workspace.is_some() || self.view.is_some()).then_some(seed)
    }

    pub fn handle(
        &mut self,
        profile: &Path,
        root: &Path,
        id: usize,
        token: u32,
        data: &Value,
    ) -> Result<Value, &'static str> {
        let action = data["action"].as_str().ok_or(HOST)?;
        let count = data.as_object().ok_or(HOST)?.len();
        if data["project"].as_str() != root.to_str() || !root.is_absolute() || token == 0 {
            return Err(HOST);
        }
        match (action, count) {
            ("workspace", 2) => {
                let watch = Watch::start(root, id, token, true, self.emit.clone())?;
                let result = workspace::workspace(root, profile)?;
                self.workspace = Some(watch);
                Ok(result)
            }
            ("workspaceBranches", 2) => workspace::branches(root),
            ("status", 2) => {
                let watch = Watch::start(root, id, token, false, self.emit.clone())?;
                let result = status::status(root)?;
                if result["workspacePrefix"]
                    .as_str()
                    .is_some_and(|v| !v.is_empty())
                {
                    return Err(HOST);
                }
                self.view = Some((watch, result.clone()));
                Ok(result)
            }
            ("repositories", 3) | ("diff", 5) => {
                let (watch, status) = self.view.as_ref().ok_or(HOST)?;
                if watch.id != id
                    || watch.project != data["project"]
                    || data["version"] != watch.version
                {
                    return Err("invalid_request");
                }
                if action == "repositories" {
                    return repositories(root, status);
                }
                if data.get("oid") != Some(&Value::Null) {
                    return Err(HOST);
                }
                let path = data["path"].as_str().ok_or("invalid_request")?;
                let file = status["files"]
                    .as_array()
                    .and_then(|items| items.iter().find(|f| f["path"] == path))
                    .ok_or("invalid_request")?;
                diff::diff(root, file)
            }
            _ => Err(HOST),
        }
    }
}

fn repositories(root: &Path, status: &Value) -> Result<Value, &'static str> {
    let is_repo = status["kind"] == "repo";
    let mut entries = vec![];
    if is_repo {
        let name = root
            .file_name()
            .and_then(|v| v.to_str())
            .filter(|s| safe_text(s))
            .ok_or(HOST)?;
        let upstream = &status["upstream"];
        let changed = status["files"].as_array().ok_or(HOST)?.len() as u64
            + status["omitted"].as_u64().ok_or(HOST)?;
        entries.push(json!({
            "handle":null,"name":name,"location":null,"source":"root","isRoot":true,
            "branch":status["branch"],"upstream":upstream["name"],
            "ahead":upstream["ahead"].as_u64().unwrap_or(0),"behind":upstream["behind"].as_u64().unwrap_or(0),
            "changed":changed,"unborn":status["oid"].is_null(),"failed":false,"github":status["remote"]["github"],
        }));
    }
    Ok(json!({"rootIsRepo":is_repo,"showSwitcher":false,"repositories":entries,"omitted":0}))
}
