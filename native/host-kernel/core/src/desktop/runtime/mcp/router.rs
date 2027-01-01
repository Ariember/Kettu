//! A turn gets its own authenticated listeners. Only the broker owns upstream
//! commands, connections and credentials. Shared instances never share grants.

#[cfg(test)]
mod tests;
mod worker;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{ConfiguredServer, INVALID_MCP_CONFIG, OPERATION_RESTRICTED};
use crate::desktop::runtime::{
    DriverResult,
    builtin::{AuthMode, BuiltinMcpConfig, BuiltinMcpServer, CancelToken},
};

const UNAVAILABLE: &str = "mcp_unavailable";
const CANCELLED: &str = "mcp_cancelled";
const BUSY: &str = "mcp_busy";
type RpcResult = Result<Value, (i64, String)>;

pub(super) fn plan(mut entry: Value, server: &ConfiguredServer, project_local: bool) -> Value {
    let command = entry["type"] == "stdio";
    if (project_local && entry["type"] != "sse")
        || (command && server.run_mode.as_deref() == Some("agent") && server.tools_off.is_empty())
    {
        return entry;
    }
    let mode = if !command {
        "link"
    } else {
        match server.run_mode.as_deref() {
            Some("all") => "all",
            Some("folder") => "folder",
            _ => "session",
        }
    };
    entry["_route"] = json!({
        "id": server.id, "mode": mode, "toolsOff": server.tools_off,
        "idleMinutes": server.idle_minutes.unwrap_or(10),
        "startSeconds": server.start_seconds.unwrap_or(if command { 30 } else { 60 }),
        "projectLocal": project_local,
    });
    entry
}

#[derive(Default)]
pub struct Routes {
    listeners: Vec<BuiltinMcpServer>,
    links: HashMap<String, Link>,
    session: Arc<OnceLock<(String, PathBuf)>>,
}

impl Routes {
    pub fn is_empty(&self) -> bool {
        self.listeners.is_empty()
    }

    pub fn ports(&self) -> impl Iterator<Item = u16> + '_ {
        self.listeners.iter().map(BuiltinMcpServer::port)
    }

    pub fn link(&self, id: &str) -> Option<Link> {
        self.links.get(id).cloned()
    }

    /// A new worktree's actual cwd and session id are known only after creation.
    pub fn activate(&self, session: &str, cwd: &Path) -> DriverResult<()> {
        if self.is_empty() {
            return Ok(());
        }
        if session.is_empty() || !cwd.is_absolute() {
            return Err(OPERATION_RESTRICTED);
        }
        self.session
            .set((session.to_owned(), cwd.to_owned()))
            .map_err(|_| OPERATION_RESTRICTED)
    }

    pub fn cancel(&self) {
        for link in self.links.values() {
            link.cancel.cancel();
        }
        for listener in &self.listeners {
            listener.cancel();
        }
    }
}

impl Drop for Routes {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[derive(Clone)]
pub struct Link {
    grant: Arc<Grant>,
    pool: Pool,
    cancel: CancelToken,
}

impl Link {
    pub(crate) fn reconnect(&self, profile: &Path, id: &str) -> DriverResult<usize> {
        if self.grant.id != id || self.grant.profile != profile || self.cancel.is_cancelled() {
            return Err(OPERATION_RESTRICTED);
        }
        self.grant.policy()?;
        let key = self.grant.key()?;
        self.pool
            .workers
            .lock()
            .map_err(|_| UNAVAILABLE)?
            .remove(&key);
        let rpc = |method: &str, params: &Value| {
            self.pool
                .forward(&self.grant, method, params, self.cancel.clone())
                .map_err(|_| UNAVAILABLE)
        };
        let hello = rpc("initialize", &json!({"protocolVersion":"2025-11-25"}))?;
        worker::inspect(&hello, |params| rpc("tools/list", params))
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Key {
    profile: PathBuf,
    spec: [u8; 32],
    session: Option<String>,
    folder: PathBuf,
}

#[derive(Clone, Default)]
pub struct Pool {
    workers: Arc<Mutex<HashMap<Key, Arc<mpsc::SyncSender<Call>>>>>,
}

struct Grant {
    profile: PathBuf,
    project: PathBuf,
    session: Arc<OnceLock<(String, PathBuf)>>,
    agent: String,
    id: String,
    spec: Value,
}

struct Call {
    method: String,
    params: Value,
    cancel: CancelToken,
    grant: Arc<Grant>,
    reply: mpsc::Sender<RpcResult>,
}

fn error(code: &'static str) -> (i64, String) {
    (
        match code {
            CANCELLED => -32800,
            "invalid_params" | OPERATION_RESTRICTED => -32602,
            "method_not_found" => -32601,
            _ => -32000,
        },
        code.to_owned(),
    )
}

impl Pool {
    /// Convert host-only plans to driver entries before validation. Binding
    /// does not run programs, contact a server or read an OAuth access token.
    pub fn bind(
        &self,
        profile: &Path,
        agent: &str,
        project: &Path,
        entries: &mut [Value],
    ) -> DriverResult<Routes> {
        let mut routes = Routes::default();
        for entry in entries {
            let Some(route) = entry.get("_route") else {
                continue;
            };
            let name = entry["name"].as_str().ok_or(INVALID_MCP_CONFIG)?;
            let config = BuiltinMcpConfig::new(vec![])
                .with_server_name(name)
                .with_auth_mode(AuthMode::for_agent(agent)?);
            let grant = Arc::new(Grant {
                profile: profile.to_owned(),
                project: project.to_owned(),
                session: routes.session.clone(),
                agent: agent.to_owned(),
                id: route["id"].as_str().ok_or(INVALID_MCP_CONFIG)?.to_owned(),
                spec: entry.clone(),
            });
            // Remote MCP session ids belong to one client, even when the
            // server's saved settings name a command sharing mode.
            let pool = if route["mode"] == "link" {
                Self::default()
            } else {
                self.clone()
            };
            routes.links.insert(
                grant.id.clone(),
                Link {
                    grant: grant.clone(),
                    pool: pool.clone(),
                    cancel: CancelToken::default(),
                },
            );
            let listener = BuiltinMcpServer::route(config, move |method, params, cancel| {
                pool.forward(&grant, method, params, cancel)
            })?;
            *entry = listener.turn_entry();
            routes.listeners.push(listener);
        }
        Ok(routes)
    }

    fn forward(
        &self,
        grant: &Arc<Grant>,
        method: &str,
        params: &Value,
        cancel: CancelToken,
    ) -> RpcResult {
        if !matches!(
            method,
            "initialize"
                | "tools/list"
                | "tools/call"
                | "resources/list"
                | "resources/read"
                | "resources/templates/list"
                | "prompts/list"
                | "prompts/get"
                | "completion/complete"
        ) {
            return Err(error("method_not_found"));
        }
        if (!params.is_null() && !params.is_object())
            || (method == "initialize"
                && params["protocolVersion"].as_str().is_none_or(str::is_empty))
            || (method == "tools/call"
                && (params["name"].as_str().is_none_or(str::is_empty)
                    || params.get("arguments").is_some_and(|a| !a.is_object())))
        {
            return Err(error("invalid_params"));
        }
        if cancel.is_cancelled() {
            return Err(error(CANCELLED));
        }
        let key = grant.key().map_err(error)?;
        let (reply, response) = mpsc::channel();
        let call = Call {
            grant: grant.clone(),
            method: method.to_owned(),
            params: params.clone(),
            cancel: cancel.clone(),
            reply,
        };
        self.submit(key, call).map_err(error)?;
        loop {
            match response.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(error(UNAVAILABLE)),
                Err(mpsc::RecvTimeoutError::Timeout) if cancel.is_cancelled() => {
                    return Err(error(CANCELLED));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn submit(&self, key: Key, call: Call) -> DriverResult<()> {
        let mut workers = self.workers.lock().map_err(|_| UNAVAILABLE)?;
        let call = if let Some(sender) = workers.get(&key) {
            match sender.try_send(call) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Full(_)) => return Err(BUSY),
                // A disconnected queue proves this call was never delivered.
                Err(mpsc::TrySendError::Disconnected(call)) => call,
            }
        } else {
            call
        };
        let (sender, receiver) = mpsc::sync_channel(16);
        let sender = Arc::new(sender);
        let owner = Arc::downgrade(&self.workers);
        let identity = Arc::downgrade(&sender);
        let folder = key.folder.clone();
        let worker_key = key.clone();
        let disconnect = move || {
            if let Some(owner) = owner.upgrade()
                && let Ok(mut workers) = owner.lock()
                && workers
                    .get(&worker_key)
                    .is_some_and(|s| identity.ptr_eq(&Arc::downgrade(s)))
            {
                workers.remove(&worker_key);
            }
        };
        std::thread::Builder::new()
            .name("mcp-upstream".into())
            .spawn(move || {
                worker::run(&folder, call, receiver, disconnect.clone());
                disconnect();
            })
            .map_err(|_| UNAVAILABLE)?;
        workers.insert(key, sender);
        Ok(())
    }
}

/// An explicit library check has no session grants. Only initialize and list
/// may run, with no working directory from an arbitrary client request.
pub(crate) fn probe(profile: &Path, id: &str) -> DriverResult<usize> {
    let (_, root) = super::load_effective_settings(profile, &json!({}))?;
    let server = super::extract_configured_servers(&root, cfg!(windows))?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or("not_found")?;
    if server.projects.is_some()
        || matches!(&server.spec, super::McpSpec::Stdio {command, ..} if !Path::new(command).is_absolute() && command.contains(['/', '\\']))
    {
        return Err("project_only");
    }
    let mut spec = super::build_turn_entry(
        profile,
        &server,
        "mcp",
        super::market_keys_exists(profile)?,
        &super::load_held_tool_servers(profile)?,
        cfg!(windows),
    )?;
    let timeout = server
        .start_seconds
        .unwrap_or(if spec["type"] == "stdio" { 30 } else { 60 });
    spec["_route"] = json!({"startSeconds":timeout});
    worker::probe(profile, id, &spec, Duration::from_secs(timeout))
}

impl Grant {
    fn key(&self) -> DriverResult<Key> {
        let (session, cwd) = self.session.get().ok_or(OPERATION_RESTRICTED)?;
        let mode = self.spec["_route"]["mode"]
            .as_str()
            .ok_or(INVALID_MCP_CONFIG)?;
        let folder = if mode == "all" {
            std::env::home_dir().ok_or(UNAVAILABLE)?
        } else {
            cwd.clone()
        };
        let folder = std::fs::canonicalize(folder).map_err(|_| UNAVAILABLE)?;
        let mut spec = self.spec.clone();
        spec["_route"]["toolsOff"] = Value::Null;
        Ok(Key {
            profile: self.profile.clone(),
            spec: Sha256::digest(serde_json::to_vec(&spec).map_err(|_| INVALID_MCP_CONFIG)?).into(),
            folder,
            session: matches!(mode, "session" | "link").then(|| session.clone()),
        })
    }

    // Re-evaluate the exact server at dispatch time. A queued call cannot
    // outlive a switch, a project grant, or a change of command or endpoint.
    fn policy(&self) -> DriverResult<HashSet<String>> {
        let project_local = self.spec["_route"]["projectLocal"] == true;
        let current = if project_local {
            super::servers(&self.profile, &json!({}), &self.agent, &self.project)?
        } else {
            super::required_servers(
                &self.profile,
                &json!({}),
                &self.agent,
                &self.project,
                std::slice::from_ref(&self.id),
            )?
        };
        let mut entry = current
            .into_iter()
            .find(|e| e["_route"]["id"] == self.id)
            .ok_or(OPERATION_RESTRICTED)?;
        let disabled = entry["_route"]["toolsOff"].take();
        entry["_route"]["toolsOff"] = self.spec["_route"]["toolsOff"].clone();
        if entry != self.spec {
            return Err(OPERATION_RESTRICTED);
        }
        serde_json::from_value(disabled).map_err(|_| INVALID_MCP_CONFIG)
    }
}
