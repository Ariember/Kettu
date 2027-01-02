//! Host-only MCP authorization. Workers report progress, but only the live
//! profile owner can finish a login. A cancelled or replaced generation cannot
//! commit a late callback or expose an authorization URL to the client.

mod protocol;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use reqwest::Url;
use serde_json::{Value, json};

use super::catalog::{handle_servers_detail, project_single_mcp_server_status};
use super::servers::{exact_keys, mutate_installed_server};
use super::storage::{
    self, MarketSettings, McpServerSpec, current_epoch_ms as now, load_effective_settings,
};
use super::text::is_safe_mcp_id;
use crate::desktop::account::oauth::open_browser;
pub(crate) use protocol::public_endpoint;

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "request_failed";
const INVALID: &str = "oauth_invalid_response";
const MISSING: &str = "mcp_credentials_required";
const DENIED: &str = "operation_restricted";

fn grant(profile: &Path, id: &str, url: &str) -> Result<Value> {
    let value = storage::read_grant(profile, id)?.ok_or(MISSING)?;
    validate_grant(&value, url)?;
    Ok(value)
}

pub(super) fn validate_grant(value: &Value, url: &str) -> Result<()> {
    if value["v"] != 1
        || value["url"] != url
        || !value["savedAt"].is_number()
        || !value["reconnect"].is_null()
    {
        return Err(MISSING);
    }
    match value["kind"].as_str() {
        Some("open") => {}
        Some("browser" | "device") => {
            protocol::required(&value["tokens"], "access").map_err(|_| MISSING)?;
            if value["kind"] == "device" && !protocol::device_host(url) {
                return Err(DENIED);
            }
        }
        _ => return Err(MISSING),
    }
    Ok(())
}

pub(crate) fn require_grant(profile: &Path, id: &str, url: &str) -> Result<()> {
    grant(profile, id, url).map(drop)
}

pub(crate) fn access(
    profile: &Path,
    id: &str,
    url: &str,
    refused: Option<&str>,
) -> Result<Option<String>> {
    // Concurrent sessions can use the same rotating refresh token.
    static RENEW: Mutex<()> = Mutex::new(());
    let current = grant(profile, id, url)?;
    if current["kind"] == "open" {
        return Ok(None);
    }
    let valid = |value: &Value| {
        value["tokens"]["access"]
            .as_str()
            .filter(|access| {
                Some(*access) != refused
                    && value["tokens"]["expiresAt"]
                        .as_i64()
                        .is_none_or(|exp| exp > now() + 30_000)
            })
            .map(str::to_owned)
    };
    if let Some(access) = valid(&current) {
        return Ok(Some(access));
    }
    let _lock = RENEW.lock().map_err(|_| FAILED)?;
    let current = grant(profile, id, url)?;
    if let Some(access) = valid(&current) {
        return Ok(Some(access));
    }
    let mut updated = current.clone();
    match protocol::renew(&current) {
        Ok(tokens) => updated["tokens"] = tokens,
        Err(MISSING) => {
            storage::clear_market_oauth_if_current(profile, id, &current)?;
            return Err(MISSING);
        }
        Err(reason) => return Err(reason),
    }
    updated["savedAt"] = json!(now());
    storage::save_grant(profile, id, &updated, Some(&current))?;
    Ok(Some(
        protocol::required(&updated["tokens"], "access")?.to_owned(),
    ))
}

#[derive(Clone)]
struct Target {
    id: String,
    url: String,
    flow: Option<String>,
    sse: bool,
}

fn target(settings: &MarketSettings, id: &str) -> Result<Target> {
    if settings.hosting_enabled {
        return Err(DENIED);
    }
    let mut matches = settings.mcp_servers.iter().filter(|s| s.id == id);
    let server = matches.next().ok_or("not_found")?;
    if matches.next().is_some() || server.source == "plugin" {
        return Err(DENIED);
    }
    let McpServerSpec::Http {
        url,
        transport,
        oauth_flow,
        ..
    } = &server.spec
    else {
        return Err("invalid_request");
    };
    crate::desktop::runtime::mcp::validate_safe_http_url(url)?;
    Ok(Target {
        id: id.to_owned(),
        url: url.clone(),
        flow: oauth_flow.clone(),
        sse: transport == "sse",
    })
}

struct Flow {
    active: Arc<AtomicBool>,
    state: Value,
    browser: Option<Url>,
}

impl Drop for Flow {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub struct Manager {
    flows: HashMap<String, Flow>,
}

pub struct Progress {
    target: Target,
    active: Arc<AtomicBool>,
    stage: Stage,
}

enum Stage {
    Waiting(Value, Option<Url>),
    Done(Result<Value>),
}

pub fn handles(action: &str) -> bool {
    matches!(
        action,
        "connectMcpOAuth" | "cancelMcpOAuth" | "servers.oauthConnect" | "servers.oauthCancel"
    )
}

pub fn needs_worker(action: &str) -> bool {
    matches!(
        action,
        "reopenMcpOAuth" | "servers.oauthReopen" | "servers.detectSignIn"
    )
}

fn parse(data: &Value) -> Result<(&str, &str)> {
    let action = data["action"].as_str().ok_or("invalid_request")?;
    let id = data["serverId"]
        .as_str()
        .filter(|s| is_safe_mcp_id(s))
        .ok_or("invalid_request")?;
    let body = data.as_object().ok_or("invalid_request")?;
    if action == "servers.detectSignIn" {
        exact_keys(body, &["action", "serverId", "autoConnect"])?;
        if body.get("autoConnect").is_some_and(|v| !v.is_boolean()) {
            return Err("invalid_request");
        }
    } else {
        exact_keys(body, &["action", "serverId"])?;
    }
    Ok((action, id))
}

pub struct Completion {
    target: Target,
    outcome: Outcome,
}

enum Outcome {
    Detected(Option<Box<protocol::Discovery>>, bool),
    Reopened(String, Arc<AtomicBool>, bool),
}

impl Manager {
    pub fn busy(&self) -> bool {
        !self.flows.is_empty()
    }

    fn start(
        &mut self,
        t: Target,
        discovery: Option<Box<protocol::Discovery>>,
        notify: impl Fn(Progress) + Send + 'static,
    ) -> Result<()> {
        let kind = t.flow.as_deref().ok_or(DENIED)?;
        if t.id.is_empty() || self.flows.contains_key(&t.id) || self.flows.len() >= 16 {
            return Err("session_busy");
        }
        let active = Arc::new(AtomicBool::new(true));
        let id = t.id.clone();
        let flow = Flow {
            active: active.clone(),
            state: json!({"phase":"starting","kind":kind}),
            browser: None,
        };
        std::thread::Builder::new()
            .name("mcp-login".into())
            .spawn(move || {
                let report = |stage| {
                    notify(Progress {
                        target: t.clone(),
                        active: active.clone(),
                        stage,
                    })
                };
                let result = protocol::login(&t, discovery, &active, |state, browser| {
                    report(Stage::Waiting(state, browser))
                });
                report(Stage::Done(result));
            })
            .map_err(|_| FAILED)?;
        self.flows.insert(id, flow);
        Ok(())
    }

    pub fn request(
        &mut self,
        profile: &Path,
        raw: &Value,
        data: &Value,
        notify: impl Fn(Progress) + Send + 'static,
    ) -> Result<Value> {
        let (action, id) = parse(data)?;
        let settings = load_effective_settings(profile, raw)?;
        let t = target(&settings, id)?;
        let mut reply = if action.starts_with("servers.") {
            handle_servers_detail(profile, &settings, id, false)?
        } else {
            let status =
                project_single_mcp_server_status(profile, &settings, id)?.ok_or("not_found")?;
            json!({"action":action,"serverId":id,"status":status})
        };
        match action {
            "connectMcpOAuth" | "servers.oauthConnect" => self.start(t, None, notify)?,
            "cancelMcpOAuth" | "servers.oauthCancel" => {
                reply["cancelled"] = json!(self.flows.remove(id).is_some())
            }
            _ => return Err("invalid_request"),
        }
        self.decorate(&mut reply);
        Ok(reply)
    }

    pub fn decorate(&self, reply: &mut Value) {
        if reply["action"] == "detail" && reply["kind"] == "mcp" {
            if let Some(flow) = reply["id"].as_str().and_then(|id| self.flows.get(id))
                && reply["detail"].is_object()
            {
                reply["detail"]["oauth"] = flow.state.clone();
            }
        } else if let Some(flow) = reply["serverId"].as_str().and_then(|id| self.flows.get(id)) {
            reply["oauth"] = flow.state.clone();
        }
    }

    pub fn invalidate(&mut self, id: &str) {
        self.flows.remove(id);
    }

    pub fn worker(
        &self,
        profile: &Path,
        raw: &Value,
        data: &Value,
    ) -> Result<impl FnOnce() -> Result<Completion> + Send + 'static + use<>> {
        let (action, id) = parse(data)?;
        let settings = load_effective_settings(profile, raw)?;
        let target = target(&settings, id)?;
        let reopen = match action {
            "reopenMcpOAuth" | "servers.oauthReopen" => {
                let flow = self.flows.get(id).ok_or("not_found")?;
                if flow.state["expiresAt"]
                    .as_i64()
                    .is_none_or(|exp| exp <= now())
                {
                    return Err("oauth_expired");
                }
                Some((
                    action.to_owned(),
                    flow.active.clone(),
                    flow.browser.clone().ok_or("not_found")?,
                ))
            }
            "servers.detectSignIn" => None,
            _ => return Err("invalid_request"),
        };
        let connect = data["autoConnect"] == true;
        Ok(move || {
            let outcome = if let Some((action, active, url)) = reopen {
                if !active.load(Ordering::Acquire) {
                    return Err("not_found");
                }
                Outcome::Reopened(action, active, open_browser(&url).is_ok())
            } else {
                Outcome::Detected(protocol::detect(&target)?, connect)
            };
            Ok(Completion { target, outcome })
        })
    }

    pub fn finish(
        &mut self,
        profile: &Path,
        raw: &Value,
        done: Completion,
        notify: impl Fn(Progress) + Send + 'static,
    ) -> Result<Value> {
        let mut settings = load_effective_settings(profile, raw)?;
        let id = &done.target.id;
        let t = target(&settings, id)?;
        if t.url != done.target.url || t.flow != done.target.flow {
            return Err("conflict");
        }
        match done.outcome {
            Outcome::Detected(discovery, connect) => {
                let detected = discovery.is_some();
                let kind = if protocol::device_host(&t.url) {
                    "device"
                } else {
                    "browser"
                };
                if detected {
                    if t.flow.is_none() {
                        mutate_installed_server(profile, &settings, id, |obj| {
                            obj.get_mut("spec")
                                .and_then(Value::as_object_mut)
                                .ok_or(FAILED)?
                                .insert("oauth".into(), json!({"flow":kind}));
                            Ok(())
                        })?;
                        settings = load_effective_settings(profile, raw)?;
                    }
                    if connect {
                        self.start(target(&settings, id)?, discovery, notify)?;
                    }
                }
                let mut detail = handle_servers_detail(profile, &settings, id, false)?;
                self.decorate(&mut detail);
                Ok(
                    json!({"action":"servers.detectSignIn","serverId":id,"detail":detail,"detected":detected,"oauthFlow":detected.then_some(kind)}),
                )
            }
            Outcome::Reopened(action, active, opened) => {
                let flow = self
                    .flows
                    .get_mut(id)
                    .filter(|f| Arc::ptr_eq(&active, &f.active))
                    .ok_or("not_found")?;
                flow.state["openedOnHost"] = json!(opened);
                flow.state["errorCode"] = json!((!opened).then_some("browser_unavailable"));
                Ok(json!({"action":action,"serverId":id,"oauth":flow.state,"opened":opened}))
            }
        }
    }

    pub fn progress(&mut self, profile: &Path, raw: &Value, update: Progress) -> Vec<Value> {
        let id = &update.target.id;
        let Some(flow) = self
            .flows
            .get_mut(id)
            .filter(|f| Arc::ptr_eq(&f.active, &update.active))
        else {
            return vec![];
        };
        let checked = load_effective_settings(profile, raw)
            .and_then(|settings| target(&settings, id))
            .and_then(|t| {
                if t.url == update.target.url && t.flow == update.target.flow {
                    Ok(())
                } else {
                    Err("conflict")
                }
            });
        let (connection, state) = match checked.map(|()| update.stage) {
            Ok(Stage::Waiting(state, url)) => {
                flow.state = state.clone();
                flow.browser = url;
                ("connecting", state)
            }
            outcome => {
                self.flows.remove(id);
                let saved = outcome.and_then(|stage| match stage {
                    Stage::Done(value) => storage::save_grant(profile, id, &value?, None),
                    _ => Err(FAILED),
                });
                match saved {
                    Ok(()) => ("connected", Value::Null),
                    Err(error) => (
                        "disconnected",
                        json!({
                            "phase": if error == "oauth_expired" { "expired" } else { "failed" },
                            "kind":update.target.flow, "errorCode":error
                        }),
                    ),
                }
            }
        };
        ["mcpOAuth", "servers.oauth"]
            .into_iter()
            .map(|event| {
                json!({
                    "event":event,"serverId":id,"connectionState":connection,"oauth":state
                })
            })
            .collect()
    }
}
