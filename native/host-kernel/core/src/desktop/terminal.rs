//! Session PTYs stay in the desktop across sidecar wake and sleep.
mod agent;
use super::{
    catalog::random_uuid_v4, files::redact_log_text, shell, terminal_metadata, terminal_view::View,
};
use crate::pty::{PtyEvent, PtySession, PtySize};
use crate::screen::{TerminalScreen, TerminalSize};
pub use agent::agent_schema;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type ResultOf<T> = Result<T, &'static str>;
type Emit = Arc<dyn Fn(usize, Value) + Send + Sync>;
const SCROLLBACK: usize = 10_000;
const INVALID: &str = "invalid_request";
const FALLBACK: &str = "needs_host";

#[derive(Clone, Eq, PartialEq)]
pub struct Scope {
    pub id: usize,
    pub project: String,
    pub base: String,
    pub session: Option<String>,
}

impl Scope {
    fn matches(&self, other: &Self) -> bool {
        self.id == other.id && self.session == other.session && self.project == other.project
    }

    fn header(&self, action: &str) -> Value {
        json!({"project": self.project, "session": self.session, "action":action})
    }
}

fn dimensions(data: &Value) -> ResultOf<PtySize> {
    let number = |name: &str, min, max| {
        data[name]
            .as_u64()
            .filter(|v| (min..=max).contains(v))
            .map(|v| v as u16)
            .ok_or(INVALID)
    };
    Ok(PtySize {
        cols: number("cols", 2, 400)?,
        rows: number("rows", 1, 160)?,
    })
}

fn fields(data: &Value, allowed: &[&str]) -> ResultOf<()> {
    if data.as_object().is_some_and(|o| {
        o.keys()
            .all(|k| matches!(k.as_str(), "action" | "project") || allowed.contains(&k.as_str()))
    }) {
        Ok(())
    } else {
        Err(INVALID)
    }
}

fn merge(target: &mut Value, other: Value) {
    if let (Some(dst), Value::Object(src)) = (target.as_object_mut(), other) {
        dst.extend(src);
    }
}

struct Tab {
    owner: Option<String>,
    held: bool,
    last_output: Instant,
    scope: Scope,
    key: String,
    folder: Option<String>,
    name: String,
    shell: String,
    created: u64,
    exit: Option<i32>,
    busy: bool,
    detached: bool,
    screen: TerminalScreen,
    view: View,
    pty: PtySession,
    dirty: mpsc::SyncSender<()>,
}

impl Tab {
    fn summary(&self) -> Value {
        let size = self.screen.size();
        let title = self
            .screen
            .title()
            .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.contains(char::is_control))
            .unwrap_or(&self.shell);
        json!({
            "terminal":self.key,"name":self.name,"title":redact_log_text(title),
            "exitCode":self.exit,"busy":self.busy,"cols":size.cols,"rows":size.rows,
            "createdAt":self.created,"opener":if self.owner.is_some() {"agent"} else {"user"},"ownerAgentId":self.owner,
            "agentAllowed":self.owner.is_some(),"agentAsks":false,
            "control":if self.held {"you"} else if self.owner.is_some() && self.exit.is_none() {"agent"} else {"idle"},
            "waitingPassword":self.password(),
            "localUrl":null,"signIn":false
        })
    }

    fn schedule(&self) {
        if !self.detached {
            let _ = self.dirty.try_send(());
        }
    }

    fn frame(&mut self) -> Value {
        let mut data = self.scope.header("screen");
        merge(&mut data, self.summary());
        merge(&mut data, self.view.render(&self.screen));
        data
    }

    fn spawn(
        scope: Scope,
        settings: &Value,
        folder: Option<String>,
        size: PtySize,
        emit: Emit,
    ) -> ResultOf<Arc<Mutex<Self>>> {
        let launch = shell::resolve(Path::new(&scope.project), settings, folder.as_deref())?;
        let key = format!("native-{}", random_uuid_v4()?);
        let (dirty, pending) = mpsc::sync_channel(1);
        let (pty, events) =
            PtySession::spawn(launch.file, launch.args, launch.cwd, launch.env, size)
                .map_err(|_| "terminal_unavailable")?;
        let tab = Arc::new(Mutex::new(Self {
            owner: None,
            held: false,
            last_output: Instant::now(),
            key,
            scope,
            folder,
            pty,
            dirty,
            name: redact_log_text(&launch.name),
            shell: launch.name,
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            exit: None,
            busy: false,
            detached: false,
            screen: TerminalScreen::new(TerminalSize::new(size.cols, size.rows), SCROLLBACK),
            view: View::default(),
        }));
        let weak = Arc::downgrade(&tab);
        thread::Builder::new()
            .name("kettu-pty-events".into())
            .spawn(move || Self::pump(weak, events))
            .map_err(|_| "terminal_unavailable")?;
        let weak = Arc::downgrade(&tab);
        thread::Builder::new()
            .name("kettu-pty-view".into())
            .spawn(move || {
                // At most one pending frame. Never hold a tab lock across client backpressure.
                while pending.recv().is_ok() {
                    thread::sleep(Duration::from_millis(16));
                    let Some(tab) = weak.upgrade() else { break };
                    let (id, data) = {
                        let Ok(mut tab) = tab.lock() else { break };
                        if tab.detached {
                            continue;
                        }
                        let _ = pending.try_recv();
                        (tab.scope.id, tab.frame())
                    };
                    drop(tab);
                    emit(id, data);
                }
            })
            .map_err(|_| "terminal_unavailable")?;
        Ok(tab)
    }

    fn pump(weak: Weak<Mutex<Self>>, events: mpsc::Receiver<PtyEvent>) {
        let mut sample = Instant::now();
        loop {
            let event = events.recv_timeout(Duration::from_millis(500));
            let Some(tab) = weak.upgrade() else { return };
            let Ok(mut tab) = tab.lock() else { return };
            if sample.elapsed() >= Duration::from_millis(500) {
                sample = Instant::now();
                #[cfg(windows)]
                {
                    let busy = tab.pty.has_children();
                    if busy != tab.busy {
                        tab.busy = busy;
                        tab.schedule();
                    }
                }
            }
            match event {
                Ok(PtyEvent::Output(bytes)) => {
                    tab.last_output = Instant::now();
                    tab.screen.process_bytes(&bytes);
                    tab.view.changed();
                    for reply in tab.screen.take_pending_replies() {
                        if !tab.pty.write(reply) {
                            tab.pty.terminate();
                            break;
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                end => {
                    tab.exit = Some(if let Ok(PtyEvent::Exited(code)) = end {
                        code
                    } else {
                        -1
                    });
                    tab.busy = false;
                    tab.schedule();
                    return;
                }
            }
            tab.schedule();
        }
    }

    fn apply(&mut self, action: &str, data: &Value, result: &mut Value) -> ResultOf<()> {
        match action {
            "input" => {
                fields(data, &["terminal", "text"])?;
                let text = data["text"]
                    .as_str()
                    .filter(|t| !t.is_empty() && t.len() <= 64 * 1024)
                    .ok_or(INVALID)?;
                if self.exit.is_some() {
                    return Err("session_closed");
                }
                if !self.pty.write(text.as_bytes().to_vec()) {
                    return Err("terminal_unavailable");
                }
                self.view.scroll(&self.screen, i32::MAX);
            }
            "resize" => {
                fields(data, &["terminal", "cols", "rows"])?;
                let size = dimensions(data)?;
                self.pty.resize(size);
                self.screen.resize(TerminalSize::new(size.cols, size.rows));
                self.view.changed();
            }
            "scroll" => {
                fields(data, &["terminal", "lines"])?;
                let lines = data["lines"]
                    .as_i64()
                    .filter(|v| v.unsigned_abs() <= SCROLLBACK as u64)
                    .ok_or(INVALID)?;
                self.view.scroll(&self.screen, lines as i32);
            }
            "search" => {
                fields(
                    data,
                    &["terminal", "query", "caseSensitive", "regex", "direction"],
                )?;
                merge(result, self.view.search(&self.screen, data)?);
            }
            "clear" => {
                fields(data, &["terminal"])?;
                self.screen = TerminalScreen::new(self.screen.size(), SCROLLBACK);
                self.view.changed();
                self.view.scroll(&self.screen, i32::MAX);
            }
            "rename" => {
                fields(data, &["terminal", "name"])?;
                let name = data["name"]
                    .as_str()
                    .filter(|s| !s.contains(char::is_control))
                    .ok_or(INVALID)?
                    .trim();
                if name.encode_utf16().count() > 40 {
                    return Err(INVALID);
                }
                self.name = redact_log_text(if name.is_empty() { &self.shell } else { name });
            }
            "takeOver" | "handBack" if self.owner.is_some() => {
                fields(data, &["terminal"])?;
                self.held = action == "takeOver";
            }
            "takeOver" | "handBack" | "revokeAccess" => return Err("operation_restricted"),
            _ => return Err(INVALID),
        }
        self.schedule();
        Ok(())
    }
}

/// One manager per desktop connection. A tab is reachable only from a
/// validated workspace and row. Handles are never resolved as paths.
pub struct Terminals {
    tabs: Vec<Arc<Mutex<Tab>>>,
    emit: Emit,
}

impl Terminals {
    pub fn new(emit: impl Fn(usize, Value) + Send + Sync + 'static) -> Self {
        Self {
            tabs: Vec::new(),
            emit: Arc::new(emit),
        }
    }

    pub fn has_tabs(&self) -> bool {
        !self.tabs.is_empty()
    }

    pub fn detach(&mut self, id: usize) {
        self.tabs.retain(|tab| {
            let Ok(mut tab) = tab.lock() else {
                return false;
            };
            if tab.scope.id != id {
                return true;
            }
            tab.detached = true;
            tab.exit.is_none()
        });
    }

    pub fn merge_list(&mut self, scope: &Scope, result: &mut Value) {
        let mut reclaimed = 0;
        let mut preserved = 0;
        let Some(tabs) = result["tabs"].as_array_mut() else {
            return;
        };
        self.tabs.retain(|tab| {
            let Ok(mut tab) = tab.lock() else {
                return false;
            };
            if scope.session.is_none() {
                if tab.scope.session.is_some() || tab.scope.project != scope.project {
                    return true;
                }
                if tab.detached {
                    if tab.exit.is_some() {
                        return false;
                    }
                    tab.scope = scope.clone();
                    tab.detached = false;
                    reclaimed += 1;
                }
            } else {
                if tab.scope.id == scope.id
                    && tab.scope.project != scope.project
                    && tab.scope.session.is_none()
                {
                    tab.detached = true;
                }
                if tab.detached
                    && tab.scope.session.is_none()
                    && tab.scope.base == scope.base
                    && tab.scope.project != scope.project
                    && tab.exit.is_none()
                {
                    preserved += 1;
                }
                if tab.scope.session == scope.session {
                    if tab.scope.project != scope.project {
                        return false;
                    }
                    tab.scope = scope.clone();
                    tab.detached = false;
                } else if !tab.detached
                    && tab.scope.id == scope.id
                    && tab.scope.project == scope.project
                    && tab.scope.session.is_none()
                {
                    tab.scope = scope.clone();
                }
            }
            if !tab.detached && tab.scope == *scope {
                tabs.push(tab.summary());
                tab.schedule();
            }
            true
        });
        for (key, delta) in [
            ("preservedDraftCount", preserved),
            ("reclaimedCount", reclaimed),
        ] {
            result[key] = json!(result[key].as_u64().unwrap_or_default() + delta);
        }
    }

    pub fn close_all(&mut self, scope: &Scope, data: &Value, result: &mut Value) -> ResultOf<()> {
        fields(data, &["terminals"])?;
        let filter = if let Some(ids) = data.get("terminals") {
            Some(
                ids.as_array()
                    .filter(|a| {
                        a.len() <= 64
                            && a.iter().all(|v| {
                                v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 128)
                            })
                    })
                    .ok_or(INVALID)?,
            )
        } else {
            None
        };
        let closed = result["closed"].as_array_mut().ok_or(INVALID)?;
        self.tabs.retain(|tab| {
            let Ok(tab) = tab.lock() else { return false };
            if tab.detached
                || !tab.scope.matches(scope)
                || filter.is_some_and(|ids| !ids.iter().any(|i| i == &tab.key))
            {
                return true;
            }
            tab.pty.terminate();
            closed.push(json!(tab.key));
            false
        });
        Ok(())
    }

    pub fn handle(
        &mut self,
        profile: &Path,
        settings: &Value,
        scope: &Scope,
        data: &Value,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or(INVALID)?;
        if data["project"] != scope.project {
            return Err("operation_restricted");
        }
        let mut result = scope.header(action);
        match action {
            "list" => {
                fields(data, &[])?;
                let info = terminal_metadata::metadata(
                    profile,
                    Path::new(&scope.base),
                    Path::new(&scope.project),
                )?;
                merge(&mut result, info);
                result["tabs"] = json!([]);
                self.merge_list(scope, &mut result);
            }
            "create" => {
                if data.get("signIn").is_some()
                    || data.get("folderKey").is_some()
                    || data.get("command").is_some()
                {
                    return Err(FALLBACK);
                }
                fields(data, &["cols", "rows", "folder"])?;
                if self.tabs.len() >= 64 {
                    return Err("operation_restricted");
                }
                let folder = data
                    .get("folder")
                    .map(|f| f.as_str().map(str::to_owned).ok_or(INVALID))
                    .transpose()?;
                let tab = Tab::spawn(
                    scope.clone(),
                    settings,
                    folder,
                    dimensions(data)?,
                    self.emit.clone(),
                )?;
                {
                    let state = tab.lock().map_err(|_| "session_closed")?;
                    result["tab"] = state.summary();
                    state.schedule();
                }
                self.tabs.push(tab);
            }
            "closeAll" => {
                result["closed"] = json!([]);
                self.close_all(scope, data, &mut result)?;
            }
            _ => {
                let key = data["terminal"]
                    .as_str()
                    .filter(|k| k.starts_with("native-"))
                    .ok_or(FALLBACK)?;
                let index = self
                    .tabs
                    .iter()
                    .position(|t| {
                        t.lock().is_ok_and(|tab| {
                            tab.key == key && tab.scope.matches(scope) && !tab.detached
                        })
                    })
                    .ok_or("not_found")?;
                result["terminal"] = json!(key);
                match action {
                    "kill" => {
                        fields(data, &["terminal"])?;
                        let tab = self.tabs.remove(index);
                        let mut tab = tab.lock().map_err(|_| "session_closed")?;
                        tab.detached = true;
                        tab.pty.terminate();
                    }
                    "restart" => {
                        fields(data, &["terminal"])?;
                        let (folder, size, name) = {
                            let old = self.tabs[index].lock().map_err(|_| "session_closed")?;
                            if old.exit.is_none() {
                                return Err("operation_restricted");
                            }
                            let size = old.screen.size();
                            (
                                old.folder.clone(),
                                PtySize {
                                    cols: size.cols,
                                    rows: size.rows,
                                },
                                old.name.clone(),
                            )
                        };
                        let next =
                            Tab::spawn(scope.clone(), settings, folder, size, self.emit.clone())?;
                        {
                            let mut tab = next.lock().map_err(|_| "session_closed")?;
                            tab.name = name;
                            result["tab"] = tab.summary();
                            tab.schedule();
                        }
                        self.tabs[index] = next;
                    }
                    _ => self.tabs[index]
                        .lock()
                        .map_err(|_| "session_closed")?
                        .apply(action, data, &mut result)?,
                }
            }
        }
        Ok(result)
    }
}
