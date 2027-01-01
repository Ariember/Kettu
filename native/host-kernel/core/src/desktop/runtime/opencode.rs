//! Native OpenCode preferred localhost `opencode serve` HTTP/SSE driver.
//!
//! Matches `src/agent-host/opencode/` (`server.ts`, `connection.ts`, `mapper.ts`,
//! `options.ts`, `folders.ts`, `saved-patterns.ts`). Spawns `opencode serve --stdio`
//! directly on `127.0.0.1:0` behind a per-run random password in `OPENCODE_PASSWORD`,
//! validates the server version (`>=2.3.2 <3.0.0`) before any session side effects,
//! streams SSE events incrementally with bounded buffers, handles permission/question
//! prompts and cancellation, and guarantees process-tree cleanup on exit or drop.

mod http;
mod mapper;
mod permissions;
mod preflight;
mod process;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::{DriverResult, Event, Input, Outcome, Turn};
use http::{
    HttpError, InboxItem, MAX_SSE_EVENT_BYTES, OpenCodeHttp, QUIET_STREAM_TIMEOUT,
    SharedEventInbox, spawn_control_forwarder,
};
use mapper::{EventMapper, is_auth_error, session_of};
use permissions::{ChoiceReply, RequestAction, RequestTracker};
use preflight::{
    DEFAULT_EFFORT, ModelRef, PromptFile, PromptPayload, ValidatedTurn, build_prompt_payload,
    encode_uri_component, location_query, mentioned_skill_ids, parse_command,
    validate_turn_preflight, version_supported, with_named,
};
use process::{START_TIMEOUT, ServerProcess, StartupOutcome};

const STREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const CANCEL_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_DRAIN_TIMEOUT: Duration = Duration::from_millis(100);
const OFFER_RETRIES: usize = 60;
const OFFER_RETRY_DELAY: Duration = Duration::from_millis(100);
const MODEL_SETTLE_RETRIES: usize = 10;
const LOOP_POLL_INTERVAL: Duration = Duration::from_millis(200);
const MAX_EVENTS_PER_TURN: usize = 200_000;

/// Strict preflight determining whether this native OpenCode localhost serve driver
/// may handle `turn`. Returns `false` for explicit ACP fallback (`acp`), non-OpenCode
/// agents, unverified `kettu_*` providers, unsupported MCP transports, Windows batch
/// shims, or non-loopback serve arguments.
pub(super) fn supports(turn: &Turn) -> bool {
    preflight::supports(turn)
}

pub(super) fn validate(turn: &Turn) -> DriverResult<()> {
    validate_turn_preflight(turn).map(|_| ())
}

/// Drives one OpenCode turn over localhost `opencode serve` HTTP + SSE.
///
/// Validate the loopback API and its version before opening a session.
pub(super) fn drive(
    turn: &Turn,
    controls: Receiver<Input>,
    events: &mut dyn FnMut(Event) -> DriverResult<()>,
) -> DriverResult<Outcome> {
    let validated = validate_turn_preflight(turn)?;
    let prompt = build_prompt_payload(turn)?;

    let inbox = Arc::new(SharedEventInbox::new());
    let mut control_guard = ControlGuard::start(controls, Arc::clone(&inbox))?;

    if inbox.has_cancel() {
        return Ok(Outcome::Cancelled);
    }

    let mut environment = turn.environment.clone();
    if let Some(provider) = &turn.provider {
        environment.insert(
            "OPENCODE_CONFIG_CONTENT".into(),
            Some(provider.opencode_config()?),
        );
    }
    let started = ServerProcess::spawn_with_env(
        &turn.program,
        &validated.spawn_args,
        &turn.cwd,
        &environment,
        START_TIMEOUT,
        &mut || inbox.has_cancel(),
    );
    let mut server = match started? {
        StartupOutcome::Ready(proc) => proc,
        StartupOutcome::Cancelled => return Ok(Outcome::Cancelled),
    };

    let http = match OpenCodeHttp::new(server.url(), server.password()) {
        Ok(client) => client,
        Err(err) => {
            server.shutdown(false);
            return Err(err);
        }
    };

    let config = DriverConfig::default();
    let (outcome, sse_handle) = drive_connected(
        &http,
        &validated,
        &prompt,
        &inbox,
        events,
        &config,
        Some(&server),
    );

    // Tear down the child process before joining the SSE reader so the loopback
    // socket closes promptly and the reader thread never blocks shutdown.
    inbox.begin_shutdown();
    let graceful = matches!(outcome, Ok(Outcome::Completed));
    server.shutdown(graceful);
    if let Some(handle) = sse_handle {
        let _ = handle.join();
    }
    control_guard.stop();

    outcome
}

#[derive(Clone, Copy, Debug)]
struct DriverConfig {
    stream_connect_timeout: Duration,
    quiet_stream_timeout: Duration,
    cancel_drain_timeout: Duration,
    exit_drain_timeout: Duration,
    offer_retries: usize,
    offer_retry_delay: Duration,
    max_sse_event_bytes: usize,
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            stream_connect_timeout: STREAM_CONNECT_TIMEOUT,
            quiet_stream_timeout: QUIET_STREAM_TIMEOUT,
            cancel_drain_timeout: CANCEL_DRAIN_TIMEOUT,
            exit_drain_timeout: EXIT_DRAIN_TIMEOUT,
            offer_retries: OFFER_RETRIES,
            offer_retry_delay: OFFER_RETRY_DELAY,
            max_sse_event_bytes: MAX_SSE_EVENT_BYTES,
        }
    }
}

struct ControlGuard {
    stop: Arc<AtomicBool>,
    inbox: Arc<SharedEventInbox>,
    handle: Option<JoinHandle<()>>,
}

impl ControlGuard {
    fn start(controls: Receiver<Input>, inbox: Arc<SharedEventInbox>) -> DriverResult<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let handle = spawn_control_forwarder(controls, Arc::clone(&inbox), Arc::clone(&stop))?;
        Ok(Self {
            stop,
            inbox,
            handle: Some(handle),
        })
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.inbox.begin_shutdown();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ControlGuard {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Debug)]
struct OfferedModel {
    provider_id: String,
    id: String,
    variants: Vec<String>,
    context_window: Option<u64>,
}

impl OfferedModel {
    fn value(&self) -> String {
        format!("{}/{}", self.provider_id, self.id)
    }
}

#[derive(Clone, Debug, Default)]
struct FolderOffer {
    models: Vec<OfferedModel>,
    primary_agents: HashSet<String>,
    commands: Vec<String>,
    skills: Vec<String>,
    default_model: Option<ModelRef>,
}

impl FolderOffer {
    fn find_model(&self, value: &str) -> Option<&OfferedModel> {
        self.models.iter().find(|m| m.value() == value)
    }

    fn model_windows(&self) -> HashMap<String, u64> {
        let mut out = HashMap::new();
        for model in &self.models {
            if let Some(w) = model.context_window.filter(|v| *v > 0) {
                out.insert(model.value(), w);
            }
        }
        out
    }
}

#[derive(Clone, Debug, Default)]
struct SessionSnapshot {
    model: Option<ModelRef>,
    agent: Option<String>,
}

/// Executes the full OpenCode HTTP/SSE turn protocol against an already-running
/// loopback server endpoint. Separated from `ServerProcess::spawn_with_env` so unit tests
/// can exercise every protocol path against isolated local mock HTTP/SSE servers.
fn drive_connected(
    http: &OpenCodeHttp,
    validated: &ValidatedTurn,
    prompt: &PromptPayload,
    inbox: &Arc<SharedEventInbox>,
    events: &mut dyn FnMut(Event) -> DriverResult<()>,
    config: &DriverConfig,
    server: Option<&ServerProcess>,
) -> (DriverResult<Outcome>, Option<JoinHandle<()>>) {
    // -----------------------------------------------------------------------
    // Phase 1: Validate the loopback server before creating a session.
    // -----------------------------------------------------------------------

    if inbox.has_cancel() {
        return (Ok(Outcome::Cancelled), None);
    }

    // 1. Verify server version is within `>=2.3.2 <3.0.0`.
    let info = match http.request(Method::GET, "/api/info", None) {
        Ok(Some(val)) => val,
        Ok(None) => return (Err("invalid_response"), None),
        Err(HttpError::RedirectRejected) => return (Err("redirect_rejected"), None),
        Err(err) if err.is_auth() => return (Err("auth_required"), None),
        Err(_) => return (Err("connection_failed"), None),
    };
    let Some(version) = info.get("version").and_then(Value::as_str) else {
        return (Err("invalid_response"), None);
    };
    if !version_supported(version) {
        return (Err("unsupported_version"), None);
    }

    // 2. Open the live SSE stream and wait for `server.connected` before any mutation.
    let sse_handle = match http.start_sse(Arc::clone(inbox), config.max_sse_event_bytes) {
        Ok(handle) => handle,
        Err(_) => return (Err("stream_failed"), None),
    };

    match wait_for_server_connected(inbox, config.stream_connect_timeout, server) {
        Ok(true) => {}
        Ok(false) => return (Ok(Outcome::Cancelled), Some(sse_handle)),
        Err(err) => return (Err(err), Some(sse_handle)),
    }

    // 3. Read folder catalog (read-only) when validating options or slash commands/skills.
    let needs_offer = validated.model.is_some()
        || validated.effort.is_some()
        || validated.mode.is_some()
        || prompt.text.contains('/');

    let offer = if needs_offer {
        match read_folder_offer(http, &validated.cwd, inbox, config) {
            Ok(Some(offer)) => offer,
            Ok(None) => return (Ok(Outcome::Cancelled), Some(sse_handle)),
            Err(err) => return (Err(err), Some(sse_handle)),
        }
    } else {
        FolderOffer::default()
    };

    // 4. Verify resumed session exists (read-only) before mutating anything.
    let existing_session = if let Some(sid) = &validated.resume {
        match http.request_loaded(Method::GET, &format!("/api/session/{sid}"), None, inbox) {
            Ok(Some(val)) => parse_session_snapshot(&val),
            Ok(None) => return (Err("session_not_found"), Some(sse_handle)),
            Err(err) => return (Err(err.to_driver_err()), Some(sse_handle)),
        }
    } else {
        SessionSnapshot::default()
    };

    // 5. Validate requested model, effort, and mode against folder offer before side effects.
    let target_model = match resolve_target_model(
        validated.model.as_ref(),
        validated.effort.as_deref(),
        existing_session.model.as_ref(),
        &offer,
    ) {
        Ok(m) => m,
        Err(err) => return (Err(err), Some(sse_handle)),
    };

    if let Some(mode) = validated.mode.as_deref()
        && !offer.primary_agents.contains(mode)
    {
        return (Err("invalid_mode"), Some(sse_handle));
    }

    if inbox.has_cancel() {
        return (Ok(Outcome::Cancelled), Some(sse_handle));
    }

    // -----------------------------------------------------------------------
    // Phase 2: Session side effects begin. Never retry this turn.
    // -----------------------------------------------------------------------

    // 6. Mount caller-provided MCP servers for the folder.
    let loc_query = location_query(&validated.cwd);
    for mcp in &validated.mcp_servers {
        let route = format!(
            "/api/experimental/mcp/{}?{}",
            encode_uri_component(&mcp.name),
            loc_query
        );
        let body = json!({ "config": mcp.config });
        if let Err(err) = http.request_loaded(Method::PUT, &route, Some(&body), inbox) {
            return (Err(err.to_driver_err()), Some(sse_handle));
        }
    }

    // 7. Open or resume the session and announce its id immediately.
    let (session_id, current_session) = if let Some(sid) = &validated.resume {
        (sid.clone(), existing_session)
    } else {
        let body = json!({ "location": { "directory": validated.cwd } });
        let created = match http.request_loaded(Method::POST, "/api/session", Some(&body), inbox) {
            Ok(Some(val)) => val,
            Ok(None) => return (Err("invalid_response"), Some(sse_handle)),
            Err(err) => return (Err(err.to_driver_err()), Some(sse_handle)),
        };
        let Some(sid) = created
            .get("data")
            .and_then(|d| d.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            return (Err("invalid_response"), Some(sse_handle));
        };
        let snap = parse_session_snapshot(&created);
        (sid, snap)
    };

    if validated.model.is_none()
        && current_session
            .model
            .as_ref()
            .is_some_and(|m| m.provider_id.starts_with("kettu_"))
    {
        return (Err("provider_mismatch"), Some(sse_handle));
    }

    if let Err(err) = events(Event::Session(session_id.clone())) {
        return (Err(err), Some(sse_handle));
    }

    // 8. Apply session model/effort and mode mutations if requested.
    if let Some(desired) = target_model {
        let changed = current_session.model.as_ref() != Some(&desired);
        if changed {
            let route = format!("/api/session/{session_id}/model");
            let body = json!({ "model": desired.to_json() });
            if let Err(err) = http.request_loaded(Method::POST, &route, Some(&body), inbox) {
                return (Err(err.to_driver_err()), Some(sse_handle));
            }
        }
    }

    if let Some(mode) = validated.mode.as_deref()
        && current_session.agent.as_deref() != Some(mode)
    {
        let route = format!("/api/session/{session_id}/agent");
        let body = json!({ "agent": mode });
        if let Err(err) = http.request_loaded(Method::POST, &route, Some(&body), inbox) {
            return (Err(err.to_driver_err()), Some(sse_handle));
        }
    }

    if inbox.has_cancel() {
        return (Ok(Outcome::Cancelled), Some(sse_handle));
    }

    if let Some(expected) = validated
        .model
        .as_ref()
        .filter(|m| m.provider_id.starts_with("kettu_"))
    {
        let route = format!("/api/session/{session_id}");
        let actual = match http.request_loaded(Method::GET, &route, None, inbox) {
            Ok(Some(value)) => parse_session_snapshot(&value),
            Ok(None) => return (Err("invalid_response"), Some(sse_handle)),
            Err(err) => return (Err(err.to_driver_err()), Some(sse_handle)),
        };
        if actual
            .model
            .is_none_or(|m| m.provider_id != expected.provider_id || m.id != expected.id)
        {
            return (Err("provider_mismatch"), Some(sse_handle));
        }
    }

    // 9. Submit the prompt or slash command.
    match submit_prompt(http, &session_id, prompt, &offer, inbox) {
        Ok(SubmitOutcome::Running) => {}
        Ok(SubmitOutcome::ImmediateAnswer(answer)) => {
            if !answer.is_empty()
                && let Err(err) = events(Event::Text(answer))
            {
                return (Err(err), Some(sse_handle));
            }
            return (Ok(Outcome::Completed), Some(sse_handle));
        }
        Ok(SubmitOutcome::CompletedNoTurn) => {
            return (Ok(Outcome::Completed), Some(sse_handle));
        }
        Ok(SubmitOutcome::Cancelled) => {
            return (Ok(Outcome::Cancelled), Some(sse_handle));
        }
        Err(err) => return (Err(err), Some(sse_handle)),
    }

    // 10. Stream SSE events, permission/form interactions, and cancellation until terminal state.
    let mut mapper = EventMapper::new(std::path::PathBuf::from(&validated.cwd));
    mapper.set_model_windows(offer.model_windows());
    if let Some(active_model) = validated
        .model
        .as_ref()
        .or(current_session.model.as_ref())
        .or(offer.default_model.as_ref())
        && let Some(info) = offer.find_model(&active_model.value())
    {
        mapper.set_context_window(info.context_window);
    }

    let outcome = stream_turn(
        http,
        &session_id,
        inbox,
        &mut mapper,
        events,
        config,
        server,
    );
    (outcome, Some(sse_handle))
}

fn wait_for_server_connected(
    inbox: &SharedEventInbox,
    timeout: Duration,
    server: Option<&ServerProcess>,
) -> DriverResult<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err("startup_timeout");
        }
        let step = deadline
            .saturating_duration_since(now)
            .min(LOOP_POLL_INTERVAL);
        match inbox.recv(step) {
            InboxItem::Cancel => return Ok(false),
            InboxItem::Choice { .. } => {}
            InboxItem::Event(ev) => {
                if ev.get("type").and_then(Value::as_str) == Some("server.connected") {
                    return Ok(true);
                }
            }
            InboxItem::StreamError("redirect_rejected") => return Err("redirect_rejected"),
            InboxItem::StreamError("auth_required") => return Err("auth_required"),
            InboxItem::StreamError(_) | InboxItem::StreamClosed => return Err("stream_failed"),
            InboxItem::Timeout => {
                if server.is_some_and(ServerProcess::has_exited) {
                    return Err("agent_exited");
                }
            }
        }
    }
}

fn read_folder_offer(
    http: &OpenCodeHttp,
    cwd: &str,
    inbox: &SharedEventInbox,
    config: &DriverConfig,
) -> DriverResult<Option<FolderOffer>> {
    let query = location_query(cwd);

    // Wait for cold folder plugins to finish activating, matching `offer()` in `connection.ts`.
    let plugin_route = format!("/api/plugin?{query}");
    for _ in 0..config.offer_retries {
        if inbox.has_cancel() {
            return Ok(None);
        }
        match http.request_loaded(Method::GET, &plugin_route, None, inbox) {
            Ok(Some(val)) => {
                let empty_plugins = val
                    .get("data")
                    .and_then(Value::as_array)
                    .is_some_and(Vec::is_empty);
                if !empty_plugins {
                    break;
                }
            }
            Ok(None) => break,
            Err(HttpError::RedirectRejected) => return Err("redirect_rejected"),
            Err(err) if err.is_auth() => return Err("auth_required"),
            Err(_) => break,
        }
        thread::sleep(config.offer_retry_delay);
    }

    let mut settle_tries = 0usize;
    let mut offer = read_offer_snapshot(http, &query, inbox)?;
    for _ in 0..config.offer_retries {
        if inbox.has_cancel() {
            return Ok(None);
        }
        let missing_default = offer
            .default_model
            .as_ref()
            .is_some_and(|d| offer.find_model(&d.value()).is_none());
        let settling_models =
            (offer.models.is_empty() || missing_default) && settle_tries < MODEL_SETTLE_RETRIES;
        if !offer.primary_agents.is_empty() && !settling_models {
            break;
        }
        if !offer.primary_agents.is_empty() && (offer.models.is_empty() || missing_default) {
            settle_tries += 1;
        }
        thread::sleep(config.offer_retry_delay);
        offer = read_offer_snapshot(http, &query, inbox)?;
    }

    Ok(Some(offer))
}

fn read_offer_snapshot(
    http: &OpenCodeHttp,
    query: &str,
    inbox: &SharedEventInbox,
) -> DriverResult<FolderOffer> {
    let models_val = http
        .request_loaded(Method::GET, &format!("/api/model?{query}"), None, inbox)
        .map_err(|e| e.to_driver_err())?;
    let agents_val = http
        .request_loaded(Method::GET, &format!("/api/agent?{query}"), None, inbox)
        .map_err(|e| e.to_driver_err())?;
    let default_val = http
        .request_loaded(
            Method::GET,
            &format!("/api/model/default?{query}"),
            None,
            inbox,
        )
        .ok()
        .flatten();
    let commands_val = http
        .request_loaded(Method::GET, &format!("/api/command?{query}"), None, inbox)
        .ok()
        .flatten();
    let skills_val = http
        .request_loaded(Method::GET, &format!("/api/skill?{query}"), None, inbox)
        .ok()
        .flatten();

    let mut offer = FolderOffer::default();

    if let Some(items) = models_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_array)
    {
        for item in items.iter().take(2048) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
                continue;
            }
            let (Some(id), Some(provider_id)) = (
                obj.get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty()),
                obj.get("providerID")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty()),
            ) else {
                continue;
            };
            let variants = obj
                .get("variants")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.get("id").and_then(Value::as_str))
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let context_window = obj
                .get("limit")
                .and_then(|l| l.get("context"))
                .and_then(Value::as_u64)
                .filter(|v| *v > 0);
            offer.models.push(OfferedModel {
                provider_id: provider_id.to_owned(),
                id: id.to_owned(),
                variants,
                context_window,
            });
        }
    }

    if let Some(items) = agents_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_array)
    {
        for item in items.iter().take(512) {
            let Some(obj) = item.as_object() else {
                continue;
            };
            if obj.get("mode").and_then(Value::as_str) != Some("primary") {
                continue;
            }
            if obj.get("hidden").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            if let Some(id) = obj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                offer.primary_agents.insert(id.to_owned());
            }
        }
    }

    if let Some(d) = default_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_object)
        && let (Some(id), Some(provider_id)) = (
            d.get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
            d.get("providerID")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty()),
        )
    {
        offer.default_model = Some(ModelRef {
            provider_id: provider_id.to_owned(),
            id: id.to_owned(),
            variant: None,
        });
    }

    if let Some(items) = commands_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_array)
    {
        for item in items.iter().take(512) {
            if let Some(name) = item
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                offer.commands.push(name.to_owned());
            }
        }
    }

    if let Some(items) = skills_val
        .as_ref()
        .and_then(|v| v.get("data"))
        .and_then(Value::as_array)
    {
        for item in items.iter().take(512) {
            if let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_whitespace))
            {
                offer.skills.push(id.to_owned());
            }
        }
    }

    Ok(offer)
}

fn parse_session_snapshot(raw: &Value) -> SessionSnapshot {
    let Some(data) = raw.get("data").and_then(Value::as_object) else {
        return SessionSnapshot::default();
    };
    let model = data.get("model").and_then(Value::as_object).and_then(|m| {
        let id = m.get("id").and_then(Value::as_str)?.trim();
        let provider_id = m.get("providerID").and_then(Value::as_str)?.trim();
        if id.is_empty() || provider_id.is_empty() {
            return None;
        }
        let variant = m
            .get("variant")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty() && *v != DEFAULT_EFFORT)
            .map(str::to_owned);
        Some(ModelRef {
            provider_id: provider_id.to_owned(),
            id: id.to_owned(),
            variant,
        })
    });
    let agent = data
        .get("agent")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    SessionSnapshot { model, agent }
}

fn resolve_target_model(
    requested_model: Option<&ModelRef>,
    requested_effort: Option<&str>,
    current_model: Option<&ModelRef>,
    offer: &FolderOffer,
) -> DriverResult<Option<ModelRef>> {
    if requested_model.is_none() && requested_effort.is_none() {
        return Ok(None);
    }

    let base_model = if let Some(req) = requested_model {
        let offered = offer.find_model(&req.value()).ok_or("invalid_model")?;
        let mut chosen = ModelRef {
            provider_id: offered.provider_id.clone(),
            id: offered.id.clone(),
            variant: None,
        };
        if let Some(prev_variant) = current_model.and_then(|m| m.variant.as_deref())
            && offered.variants.iter().any(|v| v == prev_variant)
        {
            chosen.variant = Some(prev_variant.to_owned());
        }
        chosen
    } else {
        current_model
            .cloned()
            .or_else(|| offer.default_model.clone())
            .ok_or("invalid_effort")?
    };

    let mut result = base_model;
    if let Some(effort) = requested_effort {
        if effort == DEFAULT_EFFORT {
            result.variant = None;
        } else {
            let offered = offer.find_model(&result.value()).ok_or("invalid_effort")?;
            if !offered.variants.iter().any(|v| v == effort) {
                return Err("invalid_effort");
            }
            result.variant = Some(effort.to_owned());
        }
    }

    Ok(Some(result))
}

enum SubmitOutcome {
    Running,
    ImmediateAnswer(String),
    CompletedNoTurn,
    Cancelled,
}

fn submit_prompt(
    http: &OpenCodeHttp,
    session_id: &str,
    prompt: &PromptPayload,
    offer: &FolderOffer,
    inbox: &SharedEventInbox,
) -> DriverResult<SubmitOutcome> {
    let route = format!("/api/session/{session_id}");
    let command = if prompt.files.is_empty() {
        parse_command(&prompt.text)
    } else {
        None
    };

    if let Some((ref name, _)) = command
        && name == "compact"
    {
        http.request_loaded(
            Method::POST,
            &format!("{route}/compact"),
            Some(&json!({})),
            inbox,
        )
        .map_err(|e| e.to_driver_err())?;
        return Ok(SubmitOutcome::Running);
    }

    if let Some((ref name, ref cmd_text)) = command
        && offer.commands.iter().any(|c| c == name)
    {
        let mut cmd_skills = mentioned_skill_ids(cmd_text, &offer.skills, &offer.commands);
        let mut retried = false;
        loop {
            if inbox.has_cancel() {
                return Ok(SubmitOutcome::Cancelled);
            }
            let mut body = Map::new();
            body.insert("name".to_owned(), Value::String(name.clone()));
            body.insert("text".to_owned(), Value::String(cmd_text.clone()));
            if !cmd_skills.is_empty() {
                body.insert(
                    "skills".to_owned(),
                    Value::Array(cmd_skills.iter().map(|id| json!({ "id": id })).collect()),
                );
            }
            match http.request_loaded(
                Method::POST,
                &format!("{route}/command"),
                Some(&Value::Object(body)),
                inbox,
            ) {
                Ok(_) => {
                    if runs_nothing(http, session_id) {
                        return Ok(SubmitOutcome::CompletedNoTurn);
                    }
                    return Ok(SubmitOutcome::Running);
                }
                Err(HttpError::Server {
                    tag: Some(tag),
                    message,
                    ..
                }) if tag == "CommandExecutionError" => {
                    return Ok(SubmitOutcome::ImmediateAnswer(message));
                }
                Err(err) if err.tag() == Some("CommandNotFoundError") => {
                    break;
                }
                Err(err)
                    if !retried
                        && !cmd_skills.is_empty()
                        && err.tag() == Some("SkillNotFoundError") =>
                {
                    retried = true;
                    cmd_skills.clear();
                    continue;
                }
                Err(err) => return Err(err.to_driver_err()),
            }
        }
    }

    let mut files: Vec<PromptFile> = prompt.files.clone();
    let mut text = prompt.text.clone();
    let mut skills = mentioned_skill_ids(&prompt.text, &offer.skills, &offer.commands);
    let mut dropped_linked = false;
    let mut dropped_skills = false;

    loop {
        if inbox.has_cancel() {
            return Ok(SubmitOutcome::Cancelled);
        }
        let mut body = Map::new();
        body.insert("text".to_owned(), Value::String(text.clone()));
        if !files.is_empty() {
            body.insert(
                "files".to_owned(),
                Value::Array(files.iter().map(PromptFile::to_json).collect()),
            );
        }
        if !skills.is_empty() {
            body.insert(
                "skills".to_owned(),
                Value::Array(skills.iter().map(|id| json!({ "id": id })).collect()),
            );
        }

        match http.request_loaded(
            Method::POST,
            &format!("{route}/prompt"),
            Some(&Value::Object(body)),
            inbox,
        ) {
            Ok(_) => return Ok(SubmitOutcome::Running),
            Err(err)
                if !dropped_skills
                    && !skills.is_empty()
                    && err.tag() == Some("SkillNotFoundError") =>
            {
                dropped_skills = true;
                skills.clear();
                continue;
            }
            Err(err) if !dropped_linked && err.tag() == Some("InvalidRequestError") => {
                let linked: Vec<String> = files
                    .iter()
                    .filter(|f| !f.inline)
                    .map(|f| f.display_path.clone().unwrap_or_else(|| f.uri.clone()))
                    .collect();
                if linked.is_empty() {
                    return Err(err.to_driver_err());
                }
                dropped_linked = true;
                files.retain(|f| f.inline);
                text = with_named(&text, &linked);
                continue;
            }
            Err(err) => return Err(err.to_driver_err()),
        }
    }
}

fn runs_nothing(http: &OpenCodeHttp, session_id: &str) -> bool {
    let inbox_empty = http
        .request(
            Method::GET,
            &format!("/api/session/{session_id}/inbox"),
            None,
        )
        .ok()
        .flatten()
        .and_then(|v| v.get("data").and_then(Value::as_array).map(Vec::is_empty))
        .unwrap_or(true);
    let not_active = http
        .request(Method::GET, "/api/session/active", None)
        .ok()
        .flatten()
        .and_then(|v| {
            v.get("data")
                .and_then(Value::as_object)
                .map(|m| !m.contains_key(session_id))
        })
        .unwrap_or(true);
    inbox_empty && not_active
}

fn stream_turn(
    http: &OpenCodeHttp,
    session_id: &str,
    inbox: &SharedEventInbox,
    mapper: &mut EventMapper,
    events: &mut dyn FnMut(Event) -> DriverResult<()>,
    config: &DriverConfig,
    server: Option<&ServerProcess>,
) -> DriverResult<Outcome> {
    let mut tracker = RequestTracker::new();
    let mut cancelling = false;
    let mut cancel_deadline: Option<Instant> = None;
    let mut exit_deadline: Option<Instant> = None;
    let mut execution_started = false;
    let mut events_seen: usize = 0;

    loop {
        let now = Instant::now();
        let mut wait = LOOP_POLL_INTERVAL;
        if let Some(deadline) = cancel_deadline {
            if now >= deadline {
                return Ok(Outcome::Cancelled);
            }
            wait = wait.min(deadline.saturating_duration_since(now));
        }
        if let Some(deadline) = exit_deadline {
            if now >= deadline {
                return if cancelling {
                    Ok(Outcome::Cancelled)
                } else {
                    Err("server_exited")
                };
            }
            wait = wait.min(deadline.saturating_duration_since(now));
        }
        let quiet_elapsed = now.saturating_duration_since(inbox.last_activity());
        if quiet_elapsed >= config.quiet_stream_timeout {
            return if cancelling {
                Ok(Outcome::Cancelled)
            } else {
                Err("stream_timeout")
            };
        }
        wait = wait.min(config.quiet_stream_timeout.saturating_sub(quiet_elapsed));

        match inbox.recv(wait) {
            InboxItem::Cancel => {
                if !cancelling {
                    cancelling = true;
                    cancel_deadline = Some(Instant::now() + config.cancel_drain_timeout);
                    let interrupted = send_interrupt(http, session_id);
                    if interrupted == Some(false)
                        && !execution_started
                        && runs_nothing(http, session_id)
                    {
                        tracker.clear_all();
                        return Ok(Outcome::Cancelled);
                    }
                }
            }
            InboxItem::Choice { request, option } => {
                if let Some(reply) = tracker.resolve_choice(&request, &option) {
                    dispatch_choice_reply(http, session_id, reply);
                }
            }
            InboxItem::Event(ev) => {
                events_seen = events_seen.saturating_add(1);
                if events_seen > MAX_EVENTS_PER_TURN {
                    return Err("message_limit_exceeded");
                }
                if session_of(&ev) != Some(session_id) {
                    continue;
                }
                let Some(event_type) = ev.get("type").and_then(Value::as_str) else {
                    continue;
                };
                let empty = Value::Null;
                let data = ev.get("data").unwrap_or(&empty);

                match event_type {
                    "session.execution.started" => {
                        execution_started = true;
                        if cancelling {
                            let _ = send_interrupt(http, session_id);
                        }
                    }
                    "session.execution.succeeded" => {
                        tracker.clear_all();
                        return Ok(Outcome::Completed);
                    }
                    "session.execution.interrupted" => {
                        tracker.clear_all();
                        return Ok(Outcome::Cancelled);
                    }
                    "session.execution.failed" => {
                        tracker.clear_all();
                        if cancelling {
                            return Ok(Outcome::Cancelled);
                        }
                        if is_auth_error(data.get("error")) {
                            return Err("auth_required");
                        }
                        return Err("turn_failed");
                    }
                    "session.deleted" => {
                        tracker.clear_all();
                        return Err("session_closed");
                    }
                    "permission.asked" => match tracker.handle_permission_asked(data) {
                        RequestAction::Emit(event) => events(event)?,
                        RequestAction::RejectPermission { request_id } => {
                            dispatch_choice_reply(
                                http,
                                session_id,
                                ChoiceReply::Permission {
                                    request_id,
                                    decision: "reject",
                                },
                            );
                        }
                        RequestAction::CancelForm { .. } | RequestAction::Ignore => {}
                    },
                    "permission.replied" => {
                        if let Some(req_id) = data.get("requestID").and_then(Value::as_str) {
                            tracker.clear_request(req_id);
                        }
                    }
                    "form.created" => match tracker.handle_form_created(data) {
                        RequestAction::Emit(event) => events(event)?,
                        RequestAction::CancelForm { form_id } => {
                            dispatch_choice_reply(
                                http,
                                session_id,
                                ChoiceReply::FormCancel { form_id },
                            );
                        }
                        RequestAction::RejectPermission { .. } | RequestAction::Ignore => {}
                    },
                    "form.replied" | "form.cancelled" => {
                        if let Some(form_id) = data.get("id").and_then(Value::as_str) {
                            tracker.clear_request(form_id);
                        }
                    }
                    _ => {
                        for mapped in mapper.map_event(event_type, data) {
                            events(mapped)?;
                        }
                    }
                }
            }
            InboxItem::StreamError(err) => {
                tracker.clear_all();
                return if cancelling {
                    Ok(Outcome::Cancelled)
                } else {
                    Err(err)
                };
            }
            InboxItem::StreamClosed => {
                tracker.clear_all();
                return if cancelling {
                    Ok(Outcome::Cancelled)
                } else {
                    Err("stream_closed")
                };
            }
            InboxItem::Timeout => {
                if server.is_some_and(ServerProcess::has_exited) && exit_deadline.is_none() {
                    exit_deadline = Some(Instant::now() + config.exit_drain_timeout);
                }
            }
        }
    }
}

fn send_interrupt(http: &OpenCodeHttp, session_id: &str) -> Option<bool> {
    let route = format!("/api/session/{session_id}/interrupt");
    http.request(Method::POST, &route, None)
        .ok()
        .flatten()
        .and_then(|v| v.get("interrupted").and_then(Value::as_bool))
}

fn dispatch_choice_reply(http: &OpenCodeHttp, session_id: &str, reply: ChoiceReply) {
    match reply {
        ChoiceReply::Permission {
            request_id,
            decision,
        } => {
            let route = format!(
                "/api/session/{session_id}/permission/{}/reply",
                encode_uri_component(&request_id)
            );
            let _ = http.request(Method::POST, &route, Some(&json!({ "decision": decision })));
        }
        ChoiceReply::FormReply { form_id, answer } => {
            let route = format!(
                "/api/session/{session_id}/form/{}/reply",
                encode_uri_component(&form_id)
            );
            let _ = http.request(Method::POST, &route, Some(&json!({ "answer": answer })));
        }
        ChoiceReply::FormCancel { form_id } => {
            let route = format!(
                "/api/session/{session_id}/form/{}",
                encode_uri_component(&form_id)
            );
            let _ = http.request(Method::DELETE, &route, None);
        }
    }
}
