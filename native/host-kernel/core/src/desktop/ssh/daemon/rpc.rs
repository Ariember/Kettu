//! The peer supplies identifiers and options, never executables, credentials,
//! process environments or arbitrary paths to an agent.
mod files;
mod turns;
use super::*;
use crate::desktop::{
    agents, catalog, management::Management, settings, ssh::workspace, workflows::execution,
};
pub(super) use files::Watches;
use std::collections::HashMap;
use std::sync::{Mutex, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn registered(profile: &Path) -> ResultOf<Value> {
    let mut raw = settings::load_settings(profile, false, None)?.0;
    if raw["agents"].is_null() {
        raw["agents"] = json!({});
    }
    if !raw["agents"].is_object() {
        return Err("invalid_settings");
    }
    // A fresh headless host has no onboarding wizard. Discovery only checks
    // local installations. Explicitly disabled entries stay disabled.
    for id in [
        "codex",
        "claude-code",
        "pi",
        "opencode",
        "antigravity",
        "cline",
    ] {
        if raw["agents"][id].is_null() {
            raw["agents"][id] = json!({"enabled":true});
        }
    }
    if let Some(overrides) = raw["agentOverrides"].as_object().cloned() {
        for (id, options) in overrides {
            for (k, v) in options.as_object().ok_or("invalid_settings")? {
                raw["agents"][&id][k] = v.clone();
            }
        }
    }
    if let Some(binaries) = raw["agentBinaries"].as_object().cloned() {
        for (id, path) in binaries {
            raw["agents"][&id]["binaryPath"] = path;
        }
    }
    Ok(raw)
}

fn text<'a>(v: &'a Value, key: &str) -> ResultOf<&'a str> {
    v[key]
        .as_str()
        .filter(|s| !s.is_empty() && !s.contains('\0'))
        .ok_or(INVALID)
}

fn rows<'a>(v: &'a Value, key: &str) -> ResultOf<&'a Vec<Value>> {
    v[key].as_array().ok_or(FAILED)
}

fn handles(v: &Value, field: &str, key: &str) -> ResultOf<Vec<(String, String)>> {
    rows(v, field)?
        .iter()
        .map(|item| {
            Ok((
                text(item, key)?.to_owned(),
                text(item, "handle")?.to_owned(),
            ))
        })
        .collect()
}

fn fields(v: &Value, keys: &[&str]) -> ResultOf<()> {
    if !v
        .as_object()
        .is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())))
    {
        return Err(INVALID);
    }
    Ok(())
}

fn prompt(data: &Value) -> ResultOf<String> {
    let mut message = String::new();
    for item in data.as_array().ok_or(INVALID)? {
        if item["type"] != "text" {
            return Err("unsupported_op");
        }
        message.push_str(text(item, "text")?);
    }
    if message.trim().is_empty() || message.len() > 1024 * 1024 {
        return Err(INVALID);
    }
    Ok(message)
}

// The CLI sends both a workflow ceiling and a harness-specific mode. The
// workspace sends just the mode. Never interpret a ceiling as a CLI mode.
pub(super) fn create_options(agent: &str, p: &Value) -> ResultOf<Value> {
    let mut options = p.get("options").cloned().unwrap_or_else(|| json!({}));
    fields(
        &options,
        &[
            "model",
            "mode",
            "reasoning_effort",
            "effort",
            "thought_level",
        ],
    )?;
    for key in options.as_object().ok_or(INVALID)?.keys() {
        text(&options, key)?;
    }
    if let Some(tier) = p.get("permissionMode") {
        let tier = tier.as_str().ok_or(INVALID)?;
        let ceiling = match tier {
            "ask" => 1,
            "accept-edits" => 2,
            "auto" => 3,
            "full-access" => 4,
            _ => return Err(INVALID),
        };
        if let Some(mode) = options["mode"].as_str() {
            let harness = agents::catalog::harness_of(agent);
            if execution::permission_mode_rank(harness, mode).is_none_or(|rank| rank > ceiling) {
                return Err(RESTRICTED);
            }
        } else {
            let resolved = execution::resolve_step_permission_mode(
                Some(tier),
                None,
                None,
                agent,
                ceiling == 4,
            );
            options["mode"] = json!(resolved.mode.ok_or(RESTRICTED)?);
        }
    }
    Ok(options)
}

pub(super) struct Daemon {
    profile: PathBuf,
    writes: Mutex<Management>,
    turns: turns::Active,
    checked: Mutex<HashMap<String, Value>>,
    events: Mutex<Vec<mpsc::SyncSender<Arc<Value>>>>,
}

impl Daemon {
    pub(super) fn new(profile: PathBuf) -> Self {
        Self {
            profile,
            writes: Mutex::default(),
            turns: Default::default(),
            checked: Mutex::default(),
            events: Mutex::default(),
        }
    }

    pub(super) fn subscribe(&self) -> ResultOf<mpsc::Receiver<Arc<Value>>> {
        let (tx, rx) = mpsc::sync_channel(256);
        self.events.lock().map_err(|_| FAILED)?.push(tx);
        Ok(rx)
    }

    fn broadcast(&self, event: Value) -> ResultOf<()> {
        let event = Arc::new(event);
        // Closing an overrun connection forces a fresh snapshot on reconnect.
        self.events
            .lock()
            .map_err(|_| FAILED)?
            .retain(|tx| tx.try_send(event.clone()).is_ok());
        Ok(())
    }

    fn summary(&self, id: &str) -> ResultOf<Value> {
        let doc = catalog::catalog(&self.profile)?;
        let mut summary = rows(&doc, "sessions")?
            .iter()
            .find(|s| s["id"] == id)
            .cloned()
            .ok_or("not_found")?;
        self.turns.status(&mut summary)?;
        Ok(summary)
    }

    fn agents(&self, method: &str, p: &Value) -> ResultOf<Value> {
        let raw = registered(&self.profile)?;
        let mut frame = agents::agents(&self.profile, &raw)?;
        let items = frame["agents"].as_array_mut().ok_or(FAILED)?;
        if method == "agents.check" {
            let id = text(p, "agentId")?;
            if !items.iter().any(|row| row["id"] == id) {
                return Err("agent_unavailable");
            }
            let checked = agents::refresh(&self.profile, &raw, id, None)?;
            self.checked
                .lock()
                .map_err(|_| FAILED)?
                .insert(id.to_owned(), checked.clone());
            *items = vec![checked];
        }
        if method == "agents.options" {
            let checked = self.checked.lock().map_err(|_| FAILED)?;
            let mut options = Vec::new();
            for item in items {
                let item = checked.get(text(item, "id")?).unwrap_or(item);
                let mut config = Vec::new();
                for (key, category) in [("models", "model"), ("modes", "mode")] {
                    let choices = rows(item, key)?
                        .iter()
                        .map(|c| json!({"value":c["id"],"name":c["name"]}))
                        .collect::<Vec<_>>();
                    if !choices.is_empty() {
                        config.push(json!({"id":category,"category":category,"choices":choices,"value":item[category]}));
                    }
                }
                options.push(json!({"agentId":item["id"],"config":config}));
            }
            return Ok(json!(options));
        }
        for item in items {
            // The wire protocol uses available without a signIn field for unchecked CLIs.
            item["state"] = match item["state"].as_str() {
                Some("unchecked") => json!("available"),
                Some("available") => json!("ready"),
                Some("missing") => json!("not-installed"),
                Some("auth_required") => {
                    item["signIn"] = json!("required");
                    json!("available")
                }
                _ => continue,
            };
        }
        Ok(frame["agents"].take())
    }

    pub(super) fn dispatch(self: &Arc<Self>, method: &str, p: &Value) -> ResultOf<Value> {
        if !workspace::is_remote_host_method_allowed(method, p) {
            return Err(RESTRICTED);
        }
        let profile = &self.profile;
        let session = || text(p, "sessionId");
        match method {
            "agents.list" | "agents.check" | "agents.options" => self.agents(method, p),
            "projects.list" => Ok(catalog::catalog(profile)?["projects"].take()),
            "sessions.list" => {
                let mut items = catalog::catalog(profile)?["sessions"].take();
                if p["excludeArchived"] == true {
                    items
                        .as_array_mut()
                        .ok_or(FAILED)?
                        .retain(|item| item["archivedAt"].is_null());
                }
                if p.get("projectPath").is_some() {
                    let project = text(p, "projectPath")?;
                    items
                        .as_array_mut()
                        .ok_or(FAILED)?
                        .retain(|item| item["projectPath"] == project);
                }
                for item in items.as_array_mut().ok_or(FAILED)? {
                    self.turns.status(item)?;
                }
                Ok(items)
            }
            "sessions.search" => {
                fields(p, &["query", "includeArchived"])?;
                let mut request = p.clone();
                request["action"] = json!("search");
                crate::desktop::search::service(
                    profile,
                    &request,
                    None,
                    &handles(&catalog::catalog(profile)?, "sessions", "id")?,
                )
            }
            "projects.add" | "projects.pin" | "projects.archive" => {
                let mut edit = self.writes.lock().map_err(|_| FAILED)?;
                let doc = catalog::catalog(profile)?;
                let path = text(p, "path")?;
                let projects = handles(&doc, "projects", "path")?;
                let params = if method == "projects.add" {
                    files::authorize_path(&self.profile, Path::new(path))?;
                    json!({"action":"addProject","path":path})
                } else {
                    let handle = &projects
                        .iter()
                        .find(|(key, _)| key == path)
                        .ok_or("not_found")?
                        .1;
                    if method == "projects.pin" {
                        json!({"action":"pin","handle":handle,"pinned":p["pinned"]})
                    } else {
                        json!({"action":"archive","handle":handle})
                    }
                };
                let mut result = edit.projects(profile, &params, &projects, now())?;
                self.broadcast(json!({"type":"projects.changed","projects":catalog::catalog(profile)?["projects"]}))?;
                Ok(result["project"].take())
            }
            "sessions.create" => {
                fields(
                    p,
                    &[
                        "agentId",
                        "projectPath",
                        "prompt",
                        "options",
                        "requestId",
                        "from",
                        "remoteStartedBy",
                        "permissionMode",
                        "title",
                    ],
                )?;
                let message = prompt(&p["prompt"])?;
                let mut edit = self.writes.lock().map_err(|_| FAILED)?;
                let doc = catalog::catalog(profile)?;
                let agent = text(p, "agentId")?;
                let options = create_options(agent, p)?;
                let mut params = json!({"action":"createLocal","agentId":agent,"projectPath":p["projectPath"],"options":options});
                if let Some(title) = p.get("title") {
                    params["title"] = title.clone();
                }
                let created = edit.sessions(
                    profile,
                    &params,
                    &handles(&doc, "projects", "path")?,
                    &handles(&doc, "sessions", "id")?,
                    now(),
                )?;
                let id = text(&created["session"], "id")?;
                self.launch(id, message)?;
                self.summary(id)
            }
            "sessions.prompt" | "sessions.toolSend" => {
                let _guard = self.writes.lock().map_err(|_| FAILED)?;
                let message = if method == "sessions.prompt" {
                    if p["unarchive"] == true {
                        return Err("unsupported_op");
                    }
                    prompt(&p["content"])?
                } else {
                    text(p, "text")?.to_owned()
                };
                self.launch(session()?, message)?;
                Ok(json!({"delivered":"sent"}))
            }
            "sessions.cancel" => self.turns.cancel(session()?),
            "permissions.respond" => {
                self.choose(session()?, text(p, "requestId")?, text(p, "optionId")?)
            }
            "sessions.open" | "sessions.snapshot" | "sessions.page" => {
                let before = if method == "sessions.page" {
                    Some(p["before"].as_u64().ok_or(INVALID)?)
                } else {
                    None
                };
                self.snapshot(session()?, before)
            }
            "sessions.watch" => self.summary(session()?).map(|_| Value::Null),
            "sessions.show" | "sessions.unwatch" | "git.unwatch" => Ok(Value::Null),
            "sessions.rename" | "sessions.pin" | "sessions.markUnread" | "sessions.archive" => {
                let mut edit = self.writes.lock().map_err(|_| FAILED)?;
                let id = session()?;
                if self.turns.running(id)? {
                    return Err("session_busy");
                }
                let doc = catalog::catalog(profile)?;
                let sessions = handles(&doc, "sessions", "id")?;
                let handle = &sessions
                    .iter()
                    .find(|(key, _)| key == id)
                    .ok_or("not_found")?
                    .1;
                let mut params = p.clone();
                params.as_object_mut().ok_or(INVALID)?.remove("sessionId");
                params["action"] = json!(method.trim_start_matches("sessions."));
                params["handle"] = json!(handle);
                edit.sessions(
                    profile,
                    &params,
                    &handles(&doc, "projects", "path")?,
                    &sessions,
                    now(),
                )?;
                let event = if method == "sessions.archive" {
                    json!({"type":"session.removed","sessionId":id})
                } else {
                    json!({"type":"session.summary","summary":self.summary(id)?})
                };
                self.broadcast(event)?;
                Ok(Value::Null)
            }
            "sessions.toolInspect" | "sessions.toolHistory" => {
                self.history(session()?, method == "sessions.toolInspect")
            }
            "fs.roots" | "fs.listDir" | "fs.stat" | "fs.read" => files::browse(profile, method, p),
            "files.list" | "files.read" | "files.write" | "files.create" | "files.rename"
            | "files.copy" | "files.move" | "git.status" | "git.changes" => {
                files::project(profile, method, p)
            }
            _ => Err("unknown_method"),
        }
    }
}
