//! Native loopback handler for `/cli/agents` RPC requests (`kettu agents ...`).
//! Enforces independent `cli.agents.enabled` opt-in gating, strict CLI ownership
//! (`startedBy == "external:cli"`), non-escalating permission ceilings, and
//! non-blocking event/timer-driven `wait` lifecycles on the broker thread.

use super::*;
use kettu_host_core::desktop::{
    management::turn::edits,
    runtime::{
        self, Event as RuntimeEvent, Input as RuntimeInput, Outcome as RuntimeOutcome, Turn,
    },
    workflows,
};
use std::collections::HashSet;
use std::sync::mpsc;

mod modes;
mod remote_cli;
mod store;
#[cfg(test)]
mod tests;
mod transcript;

const CLI_AGENTS_STARTER: &str = "external:cli";
const CLI_AGENTS_DEFAULT_LABEL: &str = "Oinas CLI";
const CLI_AGENTS_DEFAULT_TIMEOUT_SEC: f64 = 300.0;
const CLI_AGENTS_MAX_TIMEOUT_SEC: f64 = 86_400.0;
const HISTORY_DEFAULT: usize = 5;
const HISTORY_LIMIT: usize = 20;
const HISTORY_TURN_BYTES: usize = 24 * 1024;
const LIST_DEFAULT: usize = 50;
const LIST_LIMIT: usize = 200;
const MAX_PROMPT_UNITS: usize = 100_000;
const MAX_WAITERS: usize = 64;
const MAX_LIVE_TEXT_BYTES: usize = 4 * 1024 * 1024;
const WAIT_POLL_MS: u64 = 250;
const STEER_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_SAFE_INT: u64 = 9_007_199_254_740_991;

const DISABLED_MESSAGE: &str = "Local CLI agent control is disabled. In the Oinas app, turn on \"Command line\" under Marketplace > Installed > Built into Oinas; on a daemon, run `kettu agents on`.";
const OWNERSHIP_DENIED_MESSAGE: &str = "CLI can only access sessions created by `kettu agents run`, not existing user or external MCP sessions.";

#[derive(Debug, Clone)]
struct CliError {
    pub code: &'static str,
    pub message: String,
}

impl CliError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn disabled() -> Self {
        Self::new("disabled", DISABLED_MESSAGE)
    }

    fn not_allowed(message: impl Into<String>) -> Self {
        Self::new("not_allowed", message)
    }

    fn not_found(message: impl Into<String>) -> Self {
        Self::new("not_found", message)
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid", message)
    }

    fn busy(message: impl Into<String>) -> Self {
        Self::new("busy", message)
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self::new("unavailable", message)
    }

    fn internal(message: impl Into<String>) -> Self {
        Self::new("internal", message)
    }

    fn http_status(&self) -> u16 {
        match self.code {
            "disabled" | "not_allowed" => 403,
            "not_found" => 404,
            "invalid" => 400,
            "busy" => 409,
            "unavailable" => 503,
            _ => 500,
        }
    }

    fn into_response(self) -> (u16, Value) {
        let status = self.http_status();
        let body = json!({
            "ok": false,
            "code": self.code,
            "message": self.message,
        });
        (status, body)
    }
}

fn ok_response(data: Value) -> (u16, Value) {
    (200, json!({ "ok": true, "data": data }))
}

enum ParsedRequest {
    Status,
    List {
        host: Option<String>,
        agent: Option<String>,
    },
    Run {
        project: String,
        agent: String,
        prompt: String,
        model: Option<String>,
        effort: Option<String>,
        mode: Option<String>,
        title: Option<String>,
        host: Option<String>,
    },
    Send {
        id: String,
        prompt: String,
        now: bool,
        host: Option<String>,
    },
    Wait {
        id: String,
        turn: Option<u64>,
        timeout_sec: f64,
        host: Option<String>,
    },
    Show {
        id: String,
        host: Option<String>,
    },
    History {
        id: String,
        before: Option<u64>,
        limit: usize,
        host: Option<String>,
    },
    Sessions {
        project: Option<String>,
        query: Option<String>,
        archived: bool,
        limit: usize,
        host: Option<String>,
    },
}

impl ParsedRequest {
    fn host_ref(&self) -> Option<&str> {
        match self {
            Self::Status => None,
            Self::List { host, .. }
            | Self::Run { host, .. }
            | Self::Send { host, .. }
            | Self::Wait { host, .. }
            | Self::Show { host, .. }
            | Self::History { host, .. }
            | Self::Sessions { host, .. } => host.as_deref(),
        }
    }
}

fn non_empty_string(obj: &serde_json::Map<String, Value>, field: &str) -> Result<String, CliError> {
    let Some(val) = obj.get(field) else {
        return Err(CliError::invalid(format!(
            "{field} must be a non-empty string."
        )));
    };
    let Some(s) = val.as_str() else {
        return Err(CliError::invalid(format!(
            "{field} must be a non-empty string."
        )));
    };
    if s.trim().is_empty() || s.contains('\0') {
        return Err(CliError::invalid(format!(
            "{field} must be a non-empty string."
        )));
    }
    Ok(s.to_owned())
}

fn optional_string(
    obj: &serde_json::Map<String, Value>,
    field: &str,
) -> Result<Option<String>, CliError> {
    let Some(val) = obj.get(field) else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(s) = val.as_str() else {
        return Err(CliError::invalid(format!("{field} must be a string.")));
    };
    if s.contains('\0') {
        return Err(CliError::invalid(format!(
            "{field} must be a valid string."
        )));
    }
    let trimmed = s.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

fn optional_bool(obj: &serde_json::Map<String, Value>, field: &str) -> Result<bool, CliError> {
    let Some(val) = obj.get(field) else {
        return Ok(false);
    };
    val.as_bool()
        .ok_or_else(|| CliError::invalid(format!("{field} must be a boolean.")))
}

fn optional_positive_int(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    min: u64,
    max: u64,
) -> Result<Option<u64>, CliError> {
    let Some(val) = obj.get(field) else {
        return Ok(None);
    };
    let n = val.as_u64().or_else(|| {
        let f = val.as_f64()?;
        (f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= MAX_SAFE_INT as f64)
            .then_some(f as u64)
    });
    match n {
        Some(v) if v >= min && v <= max => Ok(Some(v)),
        _ => Err(CliError::invalid(format!(
            "{field} must be an integer from {min} to {max}."
        ))),
    }
}

fn optional_timeout_sec(obj: &serde_json::Map<String, Value>) -> Result<f64, CliError> {
    let Some(val) = obj.get("timeoutSec") else {
        return Ok(CLI_AGENTS_DEFAULT_TIMEOUT_SEC);
    };
    let Some(n) = val.as_f64() else {
        return Err(CliError::invalid(format!(
            "timeoutSec must be a positive number up to {}.",
            CLI_AGENTS_MAX_TIMEOUT_SEC as u64
        )));
    };
    if !n.is_finite() || n <= 0.0 || n > CLI_AGENTS_MAX_TIMEOUT_SEC {
        return Err(CliError::invalid(format!(
            "timeoutSec must be a positive number up to {}.",
            CLI_AGENTS_MAX_TIMEOUT_SEC as u64
        )));
    }
    Ok(n)
}

fn parse_request(raw: &Value) -> Result<ParsedRequest, CliError> {
    let Some(obj) = raw.as_object() else {
        return Err(CliError::invalid(
            "Request body must be a JSON object with an \"action\" field.",
        ));
    };
    let Some(action) = obj.get("action").and_then(Value::as_str) else {
        return Err(CliError::invalid(
            "Request body must be a JSON object with an \"action\" field.",
        ));
    };
    match action {
        "status" => Ok(ParsedRequest::Status),
        "list" => Ok(ParsedRequest::List {
            host: optional_string(obj, "host")?,
            agent: optional_string(obj, "agent")?,
        }),
        "run" => {
            let prompt = non_empty_string(obj, "prompt")?;
            if prompt.encode_utf16().count() > MAX_PROMPT_UNITS {
                return Err(CliError::invalid("prompt exceeds maximum allowed length."));
            }
            Ok(ParsedRequest::Run {
                project: non_empty_string(obj, "project")?.trim().to_owned(),
                agent: non_empty_string(obj, "agent")?.trim().to_owned(),
                prompt,
                model: optional_string(obj, "model")?,
                effort: optional_string(obj, "effort")?,
                mode: optional_string(obj, "mode")?,
                title: optional_string(obj, "title")?,
                host: optional_string(obj, "host")?,
            })
        }
        "send" => {
            let prompt = non_empty_string(obj, "prompt")?;
            if prompt.encode_utf16().count() > MAX_PROMPT_UNITS {
                return Err(CliError::invalid("prompt exceeds maximum allowed length."));
            }
            Ok(ParsedRequest::Send {
                id: non_empty_string(obj, "id")?.trim().to_owned(),
                prompt,
                now: optional_bool(obj, "now")?,
                host: optional_string(obj, "host")?,
            })
        }
        "wait" => Ok(ParsedRequest::Wait {
            id: non_empty_string(obj, "id")?.trim().to_owned(),
            turn: optional_positive_int(obj, "turn", 1, MAX_SAFE_INT)?,
            timeout_sec: optional_timeout_sec(obj)?,
            host: optional_string(obj, "host")?,
        }),
        "show" => Ok(ParsedRequest::Show {
            id: non_empty_string(obj, "id")?.trim().to_owned(),
            host: optional_string(obj, "host")?,
        }),
        "history" => Ok(ParsedRequest::History {
            id: non_empty_string(obj, "id")?.trim().to_owned(),
            before: optional_positive_int(obj, "before", 1, MAX_SAFE_INT)?,
            limit: optional_positive_int(obj, "limit", 1, HISTORY_LIMIT as u64)?
                .unwrap_or(HISTORY_DEFAULT as u64) as usize,
            host: optional_string(obj, "host")?,
        }),
        "sessions" => Ok(ParsedRequest::Sessions {
            project: optional_string(obj, "project")?,
            query: optional_string(obj, "query")?,
            archived: optional_bool(obj, "archived")?,
            limit: optional_positive_int(obj, "limit", 1, LIST_LIMIT as u64)?
                .unwrap_or(LIST_DEFAULT as u64) as usize,
            host: optional_string(obj, "host")?,
        }),
        _ => Err(CliError::invalid(format!(
            "Unknown CLI agents action \"{action}\"."
        ))),
    }
}

fn tool_status_str(session_status: &str) -> &str {
    if session_status == "auth_required" {
        "failed"
    } else {
        session_status
    }
}

fn is_working_status(status: &str) -> bool {
    matches!(status, "starting" | "running" | "awaiting_permission")
}

fn is_error_status(status: &str) -> bool {
    matches!(status, "failed" | "auth_required")
}

enum WaitEval {
    Done(Value),
    Pending(Value),
}

struct WaitDecisionInput<'a> {
    pub id: &'a str,
    pub session_status: &'a str,
    pub target_turn: Option<u64>,
    pub total_turns: u64,
    pub held: bool,
    pub permission_count: usize,
    pub awaiting_permission: bool,
    pub is_working: bool,
    pub is_error: bool,
    pub pending_count: usize,
    pub error_text: Option<String>,
    pub updated_at: String,
    pub host_id: Option<&'a str>,
    pub host_name: Option<&'a str>,
    pub reply_for: &'a dyn Fn(Option<u64>) -> Option<String>,
}

fn decide_wait_outcome(input: WaitDecisionInput<'_>) -> WaitEval {
    let default_turn = input.target_turn.or_else(|| {
        if input.total_turns > 0 {
            Some(input.total_turns)
        } else if input.held {
            Some(1)
        } else {
            None
        }
    });
    let build = |status: &str, turn: Option<u64>, reply: Option<String>| {
        json!({
            "id": input.id,
            "status": status,
            "sessionStatus": input.session_status,
            "turn": turn,
            "totalTurns": input.total_turns,
            "permissionCount": input.permission_count,
            "held": input.held,
            "reply": reply,
            "error": input.error_text,
            "updatedAt": input.updated_at,
            "hostId": input.host_id,
            "hostName": input.host_name,
        })
    };

    if let Some(target) = input.target_turn {
        if input.total_turns > target {
            return WaitEval::Done(build(
                "completed",
                Some(target),
                (input.reply_for)(Some(target)),
            ));
        }
        if input.total_turns == target {
            if input.awaiting_permission {
                return WaitEval::Done(build(
                    "awaiting_permission",
                    Some(target),
                    (input.reply_for)(Some(target)),
                ));
            }
            if input.is_error {
                return WaitEval::Done(build(
                    "error",
                    Some(target),
                    (input.reply_for)(Some(target)),
                ));
            }
            if !input.is_working {
                return WaitEval::Done(build(
                    "completed",
                    Some(target),
                    (input.reply_for)(Some(target)),
                ));
            }
            return WaitEval::Pending(build("timeout", Some(target), None));
        }
        // total_turns < target
        if input.held && target == 1 {
            return WaitEval::Done(build("held", Some(1), None));
        }
        if input.awaiting_permission {
            let t = if input.total_turns > 0 {
                input.total_turns
            } else {
                target
            };
            return WaitEval::Done(build("awaiting_permission", Some(t), None));
        }
        if input.is_error {
            return WaitEval::Done(build("error", Some(target), None));
        }
        return WaitEval::Pending(build("timeout", Some(target), None));
    }

    if input.held {
        return WaitEval::Done(build("held", Some(1), None));
    }
    if input.awaiting_permission {
        return WaitEval::Done(build(
            "awaiting_permission",
            default_turn,
            (input.reply_for)(None),
        ));
    }
    if input.is_error {
        return WaitEval::Done(build("error", default_turn, (input.reply_for)(None)));
    }
    if !input.is_working && input.pending_count == 0 {
        return WaitEval::Done(build("completed", default_turn, (input.reply_for)(None)));
    }
    WaitEval::Pending(build("timeout", default_turn, None))
}

enum DispatchReply {
    Ready(u16, Value),
    Steering(Receiver<Result<Value, CliError>>),
    Remote(Box<remote_cli::RemoteJob>),
    RemoteWait(Box<remote_cli::RemoteWaitJob>),
}

enum CallKind {
    Request {
        data: Value,
        reply: Sender<DispatchReply>,
    },
    TurnEvent {
        session_id: String,
        generation: u64,
        event: RuntimeEvent,
    },
    TurnEnded {
        session_id: String,
        generation: u64,
        outcome: ResultOf<RuntimeOutcome>,
    },
    WaitCheck {
        waiter_id: u64,
    },
    RegisterRemote {
        host_id: String,
        session_id: String,
    },
    CheckEnabled {
        reply: Sender<bool>,
    },
}

pub(in super::super) struct Call {
    kind: CallKind,
}

enum Delivery {
    Immediate(Value),
    Steering(Receiver<Result<Value, CliError>>),
}

struct PendingSteer {
    prompt: String,
    turn: u64,
    reply: Sender<Result<Value, CliError>>,
}

struct CliDriver {
    routes: runtime::mcp::router::Routes,
    generation: u64,
    controls: mpsc::Sender<RuntimeInput>,
    worker: Option<thread::JoinHandle<()>>,
    transcript: Option<transcript::Transcript>,
    pending_steer: Option<PendingSteer>,
}

impl CliDriver {
    fn spawn(
        path: &Path,
        turn: Turn,
        routes: runtime::mcp::router::Routes,
        session_id: String,
        generation: u64,
        wake: Sender<Next>,
    ) -> Result<Self, &'static str> {
        routes.activate(&session_id, &turn.cwd)?;
        let transcript = transcript::Transcript::start(path, &session_id, &turn.text)?;
        let (controls, input) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("cli-turn".into())
            .spawn(move || {
                let sid = session_id.clone();
                let ev_wake = wake.clone();
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    turn.drive(input, |event| {
                        ev_wake
                            .try_send(Next::Cli(Call {
                                kind: CallKind::TurnEvent {
                                    session_id: sid.clone(),
                                    generation,
                                    event,
                                },
                            }))
                            .map_err(|_| DISCONNECTED)
                    })
                }))
                .unwrap_or(Err("agent_disconnected"));
                let _ = wake.try_send(Next::Cli(Call {
                    kind: CallKind::TurnEnded {
                        session_id,
                        generation,
                        outcome,
                    },
                }));
            })
            .map_err(|_| "agent_unavailable")?;
        Ok(Self {
            generation,
            routes,
            controls,
            worker: Some(worker),
            transcript: Some(transcript),
            pending_steer: None,
        })
    }

    fn send(&self, input: RuntimeInput) -> Result<(), &'static str> {
        self.controls.send(input).map_err(|_| "agent_disconnected")
    }

    fn steer(&mut self, prompt: &str, turn: u64) -> Result<Delivery, CliError> {
        // Codex acknowledgements are unnumbered. Keep a single slot until its
        // result arrives, including after timeout or client disconnection.
        if self.pending_steer.is_some() {
            return Err(CliError::busy(
                "Another message is awaiting Codex confirmation.",
            ));
        }
        let (reply, pending) = bounded(1);
        self.send(RuntimeInput::Steer(prompt.to_owned()))
            .map_err(|_| {
                CliError::unavailable("The agent disconnected before receiving the message.")
            })?;
        self.pending_steer = Some(PendingSteer {
            prompt: prompt.to_owned(),
            turn,
            reply,
        });
        Ok(Delivery::Steering(pending))
    }

    fn stop(&mut self) {
        self.routes.cancel();
        let _ = self.controls.send(RuntimeInput::Cancel);
    }
}

impl Drop for CliDriver {
    fn drop(&mut self) {
        super::super::turns::revoke_routes(&mut self.routes);
        self.pending_steer.take();
        let _ = self.controls.send(RuntimeInput::Cancel);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct LiveTurn {
    number: u64,
    agent_id: String,
    user: String,
    parts: Vec<String>,
    current_text: String,
    trailing_reply: String,
    has_trailing_reply: bool,
    capped: bool,
}

impl LiveTurn {
    fn new(number: u64, agent_id: String, prompt: String) -> Self {
        Self {
            number,
            agent_id,
            user: prompt,
            parts: Vec::new(),
            current_text: String::new(),
            trailing_reply: String::new(),
            has_trailing_reply: false,
            capped: false,
        }
    }

    fn push_text(&mut self, delta: &str) {
        if delta.is_empty() || self.capped {
            return;
        }
        if self.current_text.len() + delta.len() > MAX_LIVE_TEXT_BYTES {
            let mut cut = MAX_LIVE_TEXT_BYTES
                .saturating_sub(self.current_text.len())
                .min(delta.len());
            while cut > 0 && !delta.is_char_boundary(cut) {
                cut -= 1;
            }
            self.current_text.push_str(&delta[..cut]);
            self.capped = true;
        } else {
            self.current_text.push_str(delta);
        }
        if !self.current_text.trim().is_empty() {
            self.trailing_reply = self.current_text.clone();
            self.has_trailing_reply = true;
        }
    }

    fn flush_text_block(&mut self) {
        if !self.current_text.trim().is_empty() {
            let block = std::mem::take(&mut self.current_text);
            self.parts.push(block);
        } else {
            self.current_text.clear();
        }
    }

    fn push_step(&mut self, line: String) {
        self.flush_text_block();
        self.parts.push(line);
        self.trailing_reply.clear();
        self.has_trailing_reply = false;
    }

    fn push_steer(&mut self, text: &str) {
        self.push_step(format!("[the user, during the turn]\n{text}"));
    }

    fn to_record(&self) -> store::TurnRecord {
        let mut all = self.parts.clone();
        if !self.current_text.trim().is_empty() {
            all.push(self.current_text.clone());
        }
        let assistant = all.join("\n\n");
        let reply = self.has_trailing_reply.then(|| self.trailing_reply.clone());
        store::TurnRecord {
            number: self.number,
            agent_id: self.agent_id.clone(),
            user: self.user.clone(),
            assistant,
            reply,
        }
    }
}

struct CliSession {
    id: String,
    agent_id: String,
    project_path: String,
    cwd: PathBuf,
    title: String,
    acp_session_id: Option<String>,
    mode: Option<store::NamedValue>,
    model: Option<store::NamedValue>,
    effort: Option<store::NamedValue>,
    status: &'static str,
    error: Option<String>,
    held: bool,
    permission_count: usize,
    created_at: i64,
    updated_at: i64,
    turns: Vec<LiveTurn>,
    queue: VecDeque<String>,
    interrupted_for_next: bool,
    driver: Option<CliDriver>,
}

impl CliSession {
    fn is_running(&self) -> bool {
        self.driver.is_some()
    }

    fn active_generation(&self) -> Option<u64> {
        self.driver.as_ref().map(|d| d.generation)
    }

    fn latest_reply(&self) -> Option<String> {
        let last = self.turns.last()?;
        last.has_trailing_reply.then(|| last.trailing_reply.clone())
    }

    fn reply_for_turn(&self, turn_num: u64) -> Option<String> {
        let found = self.turns.iter().find(|t| t.number == turn_num)?;
        if found.has_trailing_reply {
            Some(found.trailing_reply.clone())
        } else {
            let rec = found.to_record();
            (!rec.assistant.is_empty()).then_some(rec.assistant)
        }
    }
}

struct Waiter {
    id: u64,
    session_id: String,
    target_turn: Option<u64>,
    deadline_ms: i64,
    reply: Sender<DispatchReply>,
}

#[derive(Default)]
pub(in super::super) struct State {
    next_generation: u64,
    next_waiter: u64,
    sessions: HashMap<String, CliSession>,
    waiters: HashMap<u64, Waiter>,
    remote_owned: HashSet<(String, String)>,
}

impl State {
    pub(in super::super) fn routed_ports(&self) -> impl Iterator<Item = u16> + '_ {
        self.sessions
            .values()
            .filter_map(|s| s.driver.as_ref())
            .flat_map(|d| d.routes.ports())
    }

    pub(in super::super) fn busy(&self) -> bool {
        self.sessions.values().any(CliSession::is_running)
    }

    pub(in super::super) fn shutdown(&mut self) {
        self.waiters.clear();
        for session in self.sessions.values_mut() {
            if let Some(mut driver) = session.driver.take() {
                driver.stop();
            }
        }
        self.sessions.clear();
    }

    fn next_gen(&mut self) -> Result<u64, CliError> {
        self.next_generation = self
            .next_generation
            .checked_add(1)
            .ok_or_else(|| CliError::internal("CLI turn generation overflow."))?;
        Ok(self.next_generation)
    }

    fn next_waiter_id(&mut self) -> u64 {
        self.next_waiter = self.next_waiter.wrapping_add(1).max(1);
        self.next_waiter
    }

    fn abort_all_waiters_disabled(&mut self) {
        let (status, body) = CliError::disabled().into_response();
        for (_, waiter) in self.waiters.drain() {
            let _ = waiter
                .reply
                .try_send(DispatchReply::Ready(status, body.clone()));
        }
    }

    fn is_remote_owned(&self, host_id: &str, session_id: &str) -> bool {
        self.remote_owned
            .contains(&(host_id.to_owned(), session_id.to_owned()))
    }

    fn remote_owned_for(&self, host_id: &str) -> HashSet<String> {
        self.remote_owned
            .iter()
            .filter(|(h, _)| h == host_id)
            .map(|(_, s)| s.clone())
            .collect()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn cli_enabled(raw: &Value) -> bool {
    Loopback::from_profile(raw).is_ok_and(|cfg| cfg.cli)
}

fn schedule_wait_check(wake: Sender<Next>, waiter_id: u64, delay_ms: u64) {
    let wait = Duration::from_millis(delay_ms.max(1));
    smol::spawn(async move {
        smol::Timer::after(wait).await;
        let _ = wake.try_send(Next::Cli(Call {
            kind: CallKind::WaitCheck { waiter_id },
        }));
    })
    .detach();
}

async fn check_enabled_via_broker(wake: &Sender<Next>) -> Result<bool, CliError> {
    let (tx, rx) = bounded(1);
    wake.send(Next::Cli(Call {
        kind: CallKind::CheckEnabled { reply: tx },
    }))
    .await
    .map_err(|_| CliError::unavailable("Local desktop service is unavailable."))?;
    rx.recv()
        .await
        .map_err(|_| CliError::unavailable("Local desktop service is unavailable."))
}

/// Entry point for pre-authenticated authorized Loopback CLI HTTP calls.
/// Runs off the broker thread and coordinates state access via `Next::Cli(Call)`.
pub(super) async fn request(wake: &Sender<Next>, data: Value) -> (u16, Value) {
    let (tx, rx) = bounded(1);
    if wake
        .send(Next::Cli(Call {
            kind: CallKind::Request { data, reply: tx },
        }))
        .await
        .is_err()
    {
        return CliError::unavailable("Local desktop service is unavailable.").into_response();
    }
    let reply = match rx.recv().await {
        Ok(reply) => reply,
        Err(_) => {
            return CliError::unavailable("Local desktop service is unavailable.").into_response();
        }
    };
    match reply {
        DispatchReply::Ready(status, body) => (status, body),
        DispatchReply::Steering(pending) => match await_steer(pending, STEER_TIMEOUT).await {
            Ok(data) => ok_response(data),
            Err(err) => err.into_response(),
        },
        DispatchReply::Remote(job) => {
            let outcome = smol::unblock(move || remote_cli::execute(*job)).await;
            if let Some((host_id, session_id)) = outcome.register_owned {
                let _ = wake
                    .send(Next::Cli(Call {
                        kind: CallKind::RegisterRemote {
                            host_id,
                            session_id,
                        },
                    }))
                    .await;
            }
            (outcome.status, outcome.body)
        }
        DispatchReply::RemoteWait(wait_job) => run_remote_wait(wake, wait_job).await,
    }
}

async fn await_steer(
    pending: Receiver<Result<Value, CliError>>,
    timeout: Duration,
) -> Result<Value, CliError> {
    smol::future::race(
        async {
            pending.recv().await.unwrap_or_else(|_| {
                Err(CliError::unavailable(
                    "The turn ended before Codex confirmed delivery.",
                ))
            })
        },
        async {
            smol::Timer::after(timeout).await;
            Err(CliError::unavailable(
                "Codex has not confirmed delivery. Check the session history before retrying.",
            ))
        },
    )
    .await
}

async fn run_remote_wait(
    wake: &Sender<Next>,
    wait_job: Box<remote_cli::RemoteWaitJob>,
) -> (u16, Value) {
    let job = Arc::new(wait_job);
    loop {
        match check_enabled_via_broker(wake).await {
            Ok(true) => {}
            Ok(false) => return CliError::disabled().into_response(),
            Err(err) => return err.into_response(),
        }
        let cloned = job.clone();
        let eval = smol::unblock(move || remote_cli::inspect_remote_wait(&cloned)).await;
        match eval {
            Ok(WaitEval::Done(result)) => return ok_response(result),
            Ok(WaitEval::Pending(snapshot)) => {
                let remaining = job.deadline_ms.saturating_sub(now_ms());
                if remaining <= 0 {
                    return ok_response(snapshot);
                }
                let step = (remaining as u64).min(WAIT_POLL_MS).max(10);
                smol::Timer::after(Duration::from_millis(step)).await;
            }
            Err(err) => return err.into_response(),
        }
    }
}

impl Call {
    pub(in super::super) fn dispatch(
        self,
        local: &mut Local,
        path: &Path,
        resume: &mut Resume,
        workspace: &mut Workspace,
        responses: &Sender<Event>,
    ) {
        match self.kind {
            CallKind::Request { data, reply } => {
                handle_request(local, path, resume, workspace, data, reply, responses);
            }
            CallKind::TurnEvent {
                session_id,
                generation,
                event,
            } => {
                if let RuntimeEvent::SteerResult(accepted) = &event {
                    if let Err(reason) = finish_steer(
                        &mut local.cli,
                        &session_id,
                        generation,
                        *accepted,
                        resume,
                        responses,
                    ) {
                        eprintln!("CLI steering history could not be saved ({reason}).");
                    }
                    return;
                }
                if let Some(driver) = local
                    .cli
                    .sessions
                    .get_mut(&session_id)
                    .and_then(|s| s.driver.as_mut())
                    && driver.generation == generation
                    && let Some(log) = &mut driver.transcript
                    && let Err(reason) = log.record(&session_id, &event, resume, responses)
                {
                    let _ = driver.controls.send(RuntimeInput::Cancel);
                    let outcome = Err(reason);
                    if let Err(reason) = log.finish(&session_id, &outcome, resume, responses) {
                        eprintln!("CLI turn could not be closed ({reason}).");
                    }
                    handle_turn_ended(local, path, &session_id, generation, outcome);
                    return;
                }
                handle_turn_event(local, path, &session_id, generation, event);
            }
            CallKind::TurnEnded {
                session_id,
                generation,
                outcome,
            } => {
                let Some(live) = local
                    .cli
                    .sessions
                    .get_mut(&session_id)
                    .filter(|s| s.active_generation() == Some(generation))
                else {
                    return;
                };
                let outcome =
                    if let Some(log) = live.driver.as_mut().and_then(|d| d.transcript.as_mut()) {
                        log.finish(&session_id, &outcome, resume, responses)
                            .and(outcome)
                    } else {
                        outcome
                    };
                handle_turn_ended(local, path, &session_id, generation, outcome);
                if let Err(reason) =
                    transcript::announce(local, path, &session_id, resume, workspace, responses)
                {
                    eprintln!("Could not refresh CLI session summary ({reason}).");
                }
            }
            CallKind::WaitCheck { waiter_id } => {
                handle_wait_check(local, path, waiter_id);
            }
            CallKind::RegisterRemote {
                host_id,
                session_id,
            } => {
                local.cli.remote_owned.insert((host_id, session_id));
            }
            CallKind::CheckEnabled { reply } => {
                let enabled = cli_enabled(&local.raw);
                if !enabled {
                    local.cli.abort_all_waiters_disabled();
                }
                let _ = reply.try_send(enabled);
            }
        }
    }
}

fn handle_request(
    local: &mut Local,
    path: &Path,
    resume: &mut Resume,
    workspace: &mut Workspace,
    data: Value,
    reply: Sender<DispatchReply>,
    responses: &Sender<Event>,
) {
    let parsed = match parse_request(&data) {
        Ok(req) => req,
        Err(err) => {
            let (status, body) = err.into_response();
            let _ = reply.try_send(DispatchReply::Ready(status, body));
            return;
        }
    };
    if matches!(parsed, ParsedRequest::Status) {
        let enabled = cli_enabled(&local.raw);
        let (status, body) = ok_response(json!({ "enabled": enabled }));
        let _ = reply.try_send(DispatchReply::Ready(status, body));
        return;
    }
    if !cli_enabled(&local.raw) {
        local.cli.abort_all_waiters_disabled();
        let (status, body) = CliError::disabled().into_response();
        let _ = reply.try_send(DispatchReply::Ready(status, body));
        return;
    }

    if let Some(host_ref) = parsed.host_ref()
        && !remote_cli::is_local_host_ref(Some(host_ref))
    {
        let target = match remote_cli::resolve_remote_host(local, host_ref) {
            Ok(target) => target,
            Err(err) => {
                let (status, body) = err.into_response();
                let _ = reply.try_send(DispatchReply::Ready(status, body));
                return;
            }
        };
        if let ParsedRequest::Wait {
            id,
            turn,
            timeout_sec,
            ..
        } = parsed
        {
            if !local.cli.is_remote_owned(&target.host_id, &id) {
                let (status, body) = CliError::not_allowed(
                    "CLI can only access remote sessions created by `kettu agents run`, not existing user or external MCP sessions.",
                )
                .into_response();
                let _ = reply.try_send(DispatchReply::Ready(status, body));
                return;
            }
            let timeout_ms = (timeout_sec * 1000.0).round().max(1.0) as i64;
            let _ = reply.try_send(DispatchReply::RemoteWait(Box::new(
                remote_cli::RemoteWaitJob {
                    target,
                    session_id: id,
                    target_turn: turn,
                    deadline_ms: now_ms().saturating_add(timeout_ms),
                },
            )));
            return;
        }
        let owned_sessions = local.cli.remote_owned_for(&target.host_id);
        let _ = reply.try_send(DispatchReply::Remote(Box::new(remote_cli::RemoteJob {
            target,
            request: parsed,
            owned_sessions,
        })));
        return;
    }

    match parsed {
        ParsedRequest::Wait {
            id,
            turn,
            timeout_sec,
            ..
        } => {
            local_wait(local, path, &id, turn, timeout_sec, reply);
        }
        other => {
            let starting = matches!(
                &other,
                ParsedRequest::Run { .. } | ParsedRequest::Send { .. }
            );
            let result = match other {
                ParsedRequest::List { agent, .. } => local_list(local, path, agent.as_deref()),
                ParsedRequest::Sessions {
                    project,
                    query,
                    archived,
                    limit,
                    ..
                } => local_sessions(
                    local,
                    path,
                    resume,
                    workspace,
                    project.as_deref(),
                    query.as_deref(),
                    archived,
                    limit,
                ),
                ParsedRequest::Show { id, .. } => local_show(local, path, &id),
                ParsedRequest::History {
                    id, before, limit, ..
                } => local_history(local, path, &id, before, limit),
                ParsedRequest::Run {
                    project,
                    agent,
                    prompt,
                    model,
                    effort,
                    mode,
                    title,
                    ..
                } => local_run(
                    local,
                    path,
                    resume,
                    workspace,
                    &project,
                    &agent,
                    &prompt,
                    model.as_deref(),
                    effort.as_deref(),
                    mode.as_deref(),
                    title.as_deref(),
                ),
                ParsedRequest::Send {
                    id, prompt, now, ..
                } => match local_send(local, path, &id, &prompt, now) {
                    Ok(Delivery::Immediate(data)) => Ok(data),
                    Ok(Delivery::Steering(pending)) => {
                        let _ = reply.try_send(DispatchReply::Steering(pending));
                        return;
                    }
                    Err(err) => Err(err),
                },
                ParsedRequest::Status | ParsedRequest::Wait { .. } => unreachable!(),
            };
            if starting
                && let Ok(data) = &result
                && let Some(session) = data["id"].as_str()
                && local.cli.transcript(session).is_some()
                && let Err(reason) =
                    transcript::announce(local, path, session, resume, workspace, responses)
            {
                eprintln!("Could not refresh CLI session summary ({reason}).");
            }
            let (status, body) = match result {
                Ok(data) => ok_response(data),
                Err(err) => err.into_response(),
            };
            let _ = reply.try_send(DispatchReply::Ready(status, body));
        }
    }
}

fn load_agents_frame(local: &Local, path: &Path) -> Result<Value, CliError> {
    if let Ok(fresh) = agents::agents(path, &local.registered_agents()) {
        return Ok(fresh);
    }
    local
        .agents
        .clone()
        .ok_or_else(|| CliError::unavailable("Agent catalog is unavailable."))
}

fn map_local_agent_status(state: Option<&str>) -> &'static str {
    match state {
        Some("available" | "unchecked" | "ready") => "ready",
        Some("needs_sign_in") => "needs_sign_in",
        Some("installing") => "installing",
        Some("missing" | "not_installed") => "not_installed",
        _ => "failed",
    }
}

fn local_list(local: &Local, path: &Path, filter_agent: Option<&str>) -> Result<Value, CliError> {
    let frame = load_agents_frame(local, path)?;
    let raw_agents = frame["agents"]
        .as_array()
        .ok_or_else(|| CliError::internal("Invalid agent catalog response."))?;
    let mut out_agents = Vec::new();
    for a in raw_agents {
        let Some(id) = a["id"].as_str() else {
            continue;
        };
        if let Some(only) = filter_agent
            && id != only
        {
            continue;
        }
        let harness = modes::harness_of(id);
        let name = a["name"].as_str().unwrap_or(id);
        let status = map_local_agent_status(a["state"].as_str());
        let cached = edits::cached_options(path, id).unwrap_or(Value::Null);
        let listed_modes: Vec<Value> = a["modes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let mid = m["id"].as_str()?;
                if !modes::is_mode_listed_for_cli(id, mid) {
                    return None;
                }
                Some(json!({
                    "id": mid,
                    "name": m["name"].as_str().unwrap_or(mid),
                    "description": m["description"].as_str().unwrap_or(""),
                }))
            })
            .collect();
        let models = a["models"].as_array().map(|arr| {
            let items: Vec<Value> = arr
                .iter()
                .filter_map(|m| {
                    let mid = m["id"].as_str()?;
                    let mut entry = json!({
                        "id": mid,
                        "name": m["name"].as_str().unwrap_or(mid),
                    });
                    if let Some(choices) = cached["levels"][mid]["choices"].as_array() {
                        let efforts: Vec<Value> = choices
                            .iter()
                            .filter_map(|c| {
                                c["value"]
                                    .as_str()
                                    .or_else(|| c["id"].as_str())
                                    .map(Value::from)
                            })
                            .collect();
                        if !efforts.is_empty() {
                            entry["efforts"] = Value::Array(efforts);
                        }
                    }
                    Some(entry)
                })
                .collect();
            if items.is_empty() {
                Value::Null
            } else {
                Value::Array(items)
            }
        });
        let top_efforts = cached["config"]
            .as_array()
            .and_then(|cfg| cfg.iter().find(|o| o["category"] == "thought_level"))
            .and_then(|o| o["choices"].as_array())
            .map(|choices| {
                let items: Vec<Value> = choices
                    .iter()
                    .filter_map(|c| {
                        c["value"]
                            .as_str()
                            .or_else(|| c["id"].as_str())
                            .map(Value::from)
                    })
                    .collect();
                if items.is_empty() {
                    Value::Null
                } else {
                    Value::Array(items)
                }
            });
        out_agents.push(json!({
            "id": id,
            "name": name,
            "harness": harness,
            "status": status,
            "modes": listed_modes,
            "models": models.unwrap_or(Value::Null),
            "efforts": top_efforts.unwrap_or(Value::Null),
        }));
    }
    if let Some(only) = filter_agent
        && out_agents.is_empty()
    {
        return Err(CliError::not_found(format!(
            "No agent {only} can be started here. Run `kettu agents list` to see available agents."
        )));
    }
    let roles = workflows::execution::role_summaries(path).unwrap_or_default();
    Ok(json!({
        "hostId": Value::Null,
        "hostName": Value::Null,
        "agents": out_agents,
        "roles": roles,
    }))
}

fn resolve_local_project(
    path: &Path,
    resume: &Resume,
    workspace: &Workspace,
    requested: &str,
    require_registered: bool,
) -> Result<String, CliError> {
    let wanted = requested.trim();
    let stored = store::load_projects(path)
        .map_err(|_| CliError::internal("Failed to read project index."))?;
    let mut candidates: Vec<(String, String)> = Vec::new();
    for (proj_path, _) in workspace.directory.available_projects(resume) {
        let name = stored
            .iter()
            .find(|p| workspace::same_workspace_path(&p.path, &proj_path))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| {
                Path::new(&proj_path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&proj_path)
                    .to_owned()
            });
        candidates.push((proj_path, name));
    }
    for proj in &stored {
        if !proj.archived
            && !candidates
                .iter()
                .any(|(p, _)| workspace::same_workspace_path(p, &proj.path))
        {
            candidates.push((proj.path.clone(), proj.name.clone()));
        }
    }

    for (proj_path, _) in &candidates {
        if workspace::same_workspace_path(proj_path, wanted) {
            return Ok(proj_path.clone());
        }
    }
    let name_matches: Vec<&str> = candidates
        .iter()
        .filter(|(_, name)| name.eq_ignore_ascii_case(wanted))
        .map(|(p, _)| p.as_str())
        .collect();
    if name_matches.len() == 1 {
        return Ok(name_matches[0].to_owned());
    }
    if name_matches.len() > 1 {
        return Err(CliError::invalid(format!(
            "Project name \"{requested}\" matched multiple projects; pass the full project path."
        )));
    }
    if require_registered {
        return Err(CliError::not_found(format!(
            "Project \"{requested}\" is not registered in Oinas."
        )));
    }
    Ok(wanted.to_owned())
}

enum OwnedSessionRef {
    Live(String),
    Stored(store::StoredSession),
}

fn require_local_owned_session(
    local: &Local,
    path: &Path,
    id: &str,
) -> Result<OwnedSessionRef, CliError> {
    if local.cli.sessions.contains_key(id) {
        return Ok(OwnedSessionRef::Live(id.to_owned()));
    }
    let stored = store::load_sessions(path)
        .map_err(|_| CliError::internal("Failed to read session index."))?;
    if let Some(found) = stored.iter().find(|s| s.id == id) {
        if found.started_by.as_deref() != Some(CLI_AGENTS_STARTER) {
            return Err(CliError::not_allowed(OWNERSHIP_DENIED_MESSAGE));
        }
        return Ok(OwnedSessionRef::Stored(found.clone()));
    }
    // Check live CLI sessions by acpSessionId first.
    let mut acp_matches: Vec<OwnedSessionRef> = local
        .cli
        .sessions
        .values()
        .filter(|s| s.acp_session_id.as_deref() == Some(id))
        .map(|s| OwnedSessionRef::Live(s.id.clone()))
        .collect();
    // Check persisted CLI-owned sessions by acpSessionId without exposing non-owned sessions.
    for s in stored {
        if s.started_by.as_deref() == Some(CLI_AGENTS_STARTER)
            && s.origin != "subagent"
            && !s.acp_session_id.is_empty()
            && s.acp_session_id == id
            && !local.cli.sessions.contains_key(&s.id)
        {
            acp_matches.push(OwnedSessionRef::Stored(s));
        }
    }
    match acp_matches.len() {
        1 => Ok(acp_matches.pop().unwrap()),
        0 => Err(CliError::not_found(format!(
            "Session \"{id}\" was not found."
        ))),
        _ => Err(CliError::invalid(format!(
            "Session id \"{id}\" matched multiple CLI sessions; pass the exact Oinas session id."
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
fn local_sessions(
    local: &Local,
    path: &Path,
    resume: &Resume,
    workspace: &Workspace,
    project_filter: Option<&str>,
    query: Option<&str>,
    include_archived: bool,
    limit: usize,
) -> Result<Value, CliError> {
    let target_project = match project_filter {
        Some(p) if p != "*" && !p.eq_ignore_ascii_case("all") => {
            Some(resolve_local_project(path, resume, workspace, p, false)?)
        }
        _ => None,
    };
    let needle = query.unwrap_or("").to_lowercase();
    let stored = store::load_sessions(path)
        .map_err(|_| CliError::internal("Failed to read session index."))?;

    let mut seen = HashSet::new();
    let mut rows: Vec<(i64, Value)> = Vec::new();

    for s in stored {
        if s.origin == "subagent" || s.started_by.as_deref() != Some(CLI_AGENTS_STARTER) {
            continue;
        }
        seen.insert(s.id.clone());
        if s.archived && !include_archived {
            continue;
        }
        if let Some(target) = &target_project {
            let matches_path = workspace::same_workspace_path(&s.project_path, target)
                || s.project_owner
                    .as_deref()
                    .is_some_and(|owner| workspace::same_workspace_path(owner, target));
            if !matches_path {
                continue;
            }
        }
        let live = local.cli.sessions.get(&s.id);
        let title = live
            .map(|l| l.title.clone())
            .unwrap_or_else(|| s.display_title());
        if !needle.is_empty() && !title.to_lowercase().contains(&needle) {
            continue;
        }
        let session_status = if let Some(l) = live {
            l.status
        } else if local.turns.owns(&s.id) {
            "running"
        } else if s.error.is_some() {
            "failed"
        } else {
            "ready"
        };
        let updated_at = live.map_or(s.updated_at, |l| l.updated_at.max(s.updated_at));
        let held = live.map_or(s.held_outside, |l| l.held);
        let permission_count = live.map_or_else(
            || {
                if s.permission_count > 0 {
                    s.permission_count
                } else if session_status == "awaiting_permission" {
                    1
                } else {
                    0
                }
            },
            |l| l.permission_count,
        );
        let error = live.and_then(|l| l.error.as_deref()).or(s.error.as_deref());
        let mut entry = json!({
            "id": s.id,
            "title": title,
            "agent": s.agent_id,
            "status": tool_status_str(session_status),
            "sessionStatus": session_status,
            "archived": s.archived,
            "projectPath": s.project_path,
            "updatedAt": store::iso_utc(updated_at),
            "createdAt": store::iso_utc(s.created_at),
            "held": held,
            "permissionCount": permission_count,
            "hostId": Value::Null,
            "hostName": Value::Null,
        });
        if let Some(err) = error {
            entry["error"] = json!(err);
        }
        rows.push((updated_at, entry));
    }

    // Include any live CLI session not yet reflected in sessions.json.
    for live in local.cli.sessions.values() {
        if !seen.insert(live.id.clone()) {
            continue;
        }
        if let Some(target) = &target_project
            && !workspace::same_workspace_path(&live.project_path, target)
        {
            continue;
        }
        if !needle.is_empty() && !live.title.to_lowercase().contains(&needle) {
            continue;
        }
        let mut entry = json!({
            "id": live.id,
            "title": live.title,
            "agent": live.agent_id,
            "status": tool_status_str(live.status),
            "sessionStatus": live.status,
            "archived": false,
            "projectPath": live.project_path,
            "updatedAt": store::iso_utc(live.updated_at),
            "createdAt": store::iso_utc(live.created_at),
            "held": live.held,
            "permissionCount": live.permission_count,
            "hostId": Value::Null,
            "hostName": Value::Null,
        });
        if let Some(err) = &live.error {
            entry["error"] = json!(err);
        }
        rows.push((live.updated_at, entry));
    }

    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let sessions: Vec<Value> = rows.into_iter().take(limit).map(|(_, v)| v).collect();
    Ok(json!({
        "hostId": Value::Null,
        "hostName": Value::Null,
        "sessions": sessions,
    }))
}

fn merged_turns(
    local: &Local,
    path: &Path,
    stored: Option<&store::StoredSession>,
    live: Option<&CliSession>,
    agents_frame: Option<&Value>,
) -> (
    Vec<store::TurnRecord>,
    Option<store::NamedValue>,
    Option<store::NamedValue>,
    Option<store::NamedValue>,
) {
    let persisted = stored
        .map(|s| store::read_persisted_history(path, s, agents_frame))
        .unwrap_or_default();
    let mut turns = persisted.turns;
    if let Some(l) = live {
        for lt in &l.turns {
            if let Some(slot) = turns.iter_mut().find(|t| t.number == lt.number) {
                *slot = lt.to_record();
            } else {
                turns.push(lt.to_record());
            }
        }
        turns.sort_by_key(|t| t.number);
    }
    let mode = live.and_then(|l| l.mode.clone()).or(persisted.mode);
    let model = live.and_then(|l| l.model.clone()).or(persisted.model);
    let effort = live.and_then(|l| l.effort.clone()).or(persisted.effort);
    let _ = local;
    (turns, mode, model, effort)
}

fn latest_turn_reply_from(
    turns: &[store::TurnRecord],
    live: Option<&CliSession>,
) -> Option<String> {
    if let Some(l) = live
        && let Some(rep) = l.latest_reply()
    {
        return Some(rep);
    }
    let last = turns.last()?;
    last.reply
        .clone()
        .or_else(|| (!last.assistant.is_empty()).then(|| last.assistant.clone()))
}

fn local_show(local: &Local, path: &Path, id: &str) -> Result<Value, CliError> {
    let owned = require_local_owned_session(local, path, id)?;
    let stored_all = store::load_sessions(path)
        .map_err(|_| CliError::internal("Failed to read session index."))?;
    let (session_id, stored, live) = match owned {
        OwnedSessionRef::Live(sid) => {
            let stored = stored_all.into_iter().find(|s| s.id == sid);
            let live = local.cli.sessions.get(&sid);
            (sid, stored, live)
        }
        OwnedSessionRef::Stored(s) => {
            let sid = s.id.clone();
            let live = local.cli.sessions.get(&sid);
            (sid, Some(s), live)
        }
    };
    let agents_frame = load_agents_frame(local, path).ok();
    let (turns, mode, model, effort) =
        merged_turns(local, path, stored.as_ref(), live, agents_frame.as_ref());
    let reply = latest_turn_reply_from(&turns, live);

    let title = live
        .map(|l| l.title.clone())
        .or_else(|| stored.as_ref().map(store::StoredSession::display_title))
        .unwrap_or_else(|| "Untitled session".to_owned());
    let agent_id = live
        .map(|l| l.agent_id.clone())
        .or_else(|| stored.as_ref().map(|s| s.agent_id.clone()))
        .unwrap_or_default();
    let project_path = live
        .map(|l| l.project_path.clone())
        .or_else(|| stored.as_ref().map(|s| s.project_path.clone()))
        .unwrap_or_default();
    let archived = stored.as_ref().is_some_and(|s| s.archived);
    let held = live.map_or_else(
        || stored.as_ref().is_some_and(|s| s.held_outside),
        |l| l.held,
    );
    let error = live
        .and_then(|l| l.error.clone())
        .or_else(|| stored.as_ref().and_then(|s| s.error.clone()));
    let session_status = if let Some(l) = live {
        l.status
    } else if local.turns.owns(&session_id) {
        "running"
    } else if error.is_some() {
        "failed"
    } else {
        "ready"
    };
    let permission_count = live.map_or_else(
        || {
            let n = stored.as_ref().map_or(0, |s| s.permission_count);
            if n > 0 {
                n
            } else if session_status == "awaiting_permission" {
                1
            } else {
                0
            }
        },
        |l| l.permission_count,
    );
    let updated_at = live
        .map(|l| l.updated_at)
        .into_iter()
        .chain(stored.as_ref().map(|s| s.updated_at))
        .max()
        .unwrap_or_else(now_ms);

    Ok(json!({
        "id": session_id,
        "title": title,
        "agent": agent_id,
        "status": tool_status_str(session_status),
        "sessionStatus": session_status,
        "archived": archived,
        "held": held,
        "permissionCount": permission_count,
        "projectPath": project_path,
        "mode": mode.as_ref().map(store::NamedValue::to_json).unwrap_or(Value::Null),
        "model": model.as_ref().map(store::NamedValue::to_json).unwrap_or(Value::Null),
        "effort": effort.as_ref().map(store::NamedValue::to_json).unwrap_or(Value::Null),
        "totalTurns": turns.len(),
        "reply": reply,
        "error": error,
        "updatedAt": store::iso_utc(updated_at),
        "hostId": Value::Null,
        "hostName": Value::Null,
    }))
}

fn local_history(
    local: &Local,
    path: &Path,
    id: &str,
    before: Option<u64>,
    limit: usize,
) -> Result<Value, CliError> {
    let owned = require_local_owned_session(local, path, id)?;
    let stored_all = store::load_sessions(path)
        .map_err(|_| CliError::internal("Failed to read session index."))?;
    let (session_id, stored, live) = match owned {
        OwnedSessionRef::Live(sid) => {
            let stored = stored_all.into_iter().find(|s| s.id == sid);
            let live = local.cli.sessions.get(&sid);
            (sid, stored, live)
        }
        OwnedSessionRef::Stored(s) => {
            let sid = s.id.clone();
            let live = local.cli.sessions.get(&sid);
            (sid, Some(s), live)
        }
    };
    let agents_frame = load_agents_frame(local, path).ok();
    let (turns, _, _, _) = merged_turns(local, path, stored.as_ref(), live, agents_frame.as_ref());
    let total_turns = turns.len();
    let bounded: Vec<&store::TurnRecord> = turns
        .iter()
        .filter(|t| before.is_none_or(|b| t.number < b))
        .collect();
    let start = bounded.len().saturating_sub(limit);
    let mut rendered = Vec::with_capacity(bounded.len() - start);
    for t in &bounded[start..] {
        let label = store::agent_display_label(agents_frame.as_ref(), &t.agent_id);
        let reply_str = t.reply.as_deref().unwrap_or(&t.assistant);
        let text = store::format_history_turn(
            &t.user,
            &t.assistant,
            t.reply.as_deref(),
            &label,
            HISTORY_TURN_BYTES,
        );
        rendered.push(json!({
            "number": t.number,
            "agent": label,
            "user": t.user,
            "reply": reply_str,
            "text": text,
        }));
    }
    let first = rendered.first().and_then(|t| t["number"].as_u64());
    let more_before = first.filter(|&n| n > 1);
    Ok(json!({
        "id": session_id,
        "totalTurns": total_turns,
        "moreBefore": more_before,
        "turns": rendered,
        "hostId": Value::Null,
        "hostName": Value::Null,
    }))
}

fn derive_fallback_title(prompt: &str) -> String {
    let first = prompt
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if first.is_empty() {
        return "Untitled session".to_owned();
    }
    let mut out = String::new();
    for ch in first.chars().take(80) {
        out.push(ch);
    }
    out
}

fn map_launch_error(code: &'static str, agent: &str) -> CliError {
    match code {
        "official_account_disabled"
        | "provider_account_required"
        | "agent_environment_required" => CliError::unavailable(format!(
            "Agent {agent} is not configured for local CLI launch ({code})."
        )),
        "invalid_model" | "provider_mismatch" | "invalid_project_path" => CliError::invalid(
            format!("Invalid launch configuration for agent {agent} ({code})."),
        ),
        "operation_restricted" => CliError::not_allowed(format!(
            "Agent {agent} is not permitted for this CLI launch."
        )),
        _ => CliError::unavailable(format!(
            "Agent {agent} is unavailable for native CLI execution ({code})."
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_cli_turn(
    local: &Local,
    path: &Path,
    agent: &str,
    cwd: PathBuf,
    resume_acp: Option<String>,
    model: Option<String>,
    mode: Option<String>,
    effort: Option<String>,
    prompt: &str,
) -> Result<(Turn, runtime::mcp::router::Routes), CliError> {
    let registered = local.registered_agents();
    let launch = agents::launch_turn(
        path,
        &registered,
        agent,
        model.as_deref(),
        mode.as_deref(),
        resume_acp.as_deref(),
        resume_acp.is_none(),
    )
    .map_err(|code| map_launch_error(code, agent))?;
    let mut mcp_servers = runtime::mcp::servers(path, &local.raw, agent, &cwd)
        .map_err(|code| map_launch_error(code, agent))?;
    let routes = local
        .turns
        .router
        .bind(path, agent, &cwd, &mut mcp_servers)
        .map_err(|code| map_launch_error(code, agent))?;
    let turn = Turn {
        environment: launch.environment,
        provider: launch.provider,
        agent: agent.to_owned(),
        program: launch.program,
        args: launch.args,
        cwd,
        resume: resume_acp,
        model: launch.model,
        mode,
        effort,
        text: prompt.to_owned(),
        images: Vec::new(),
        files: Vec::new(),
        mcp_servers,
    };
    if !turn.supports() {
        return Err(CliError::unavailable(format!(
            "Agent {agent} does not support native CLI turn execution."
        )));
    }
    turn.validate()
        .map_err(|code| map_launch_error(code, agent))?;
    Ok((turn, routes))
}

#[allow(clippy::too_many_arguments)]
fn local_run(
    local: &mut Local,
    path: &Path,
    resume: &mut Resume,
    workspace: &mut Workspace,
    project_arg: &str,
    agent: &str,
    prompt: &str,
    model_arg: Option<&str>,
    effort_arg: Option<&str>,
    mode_arg: Option<&str>,
    title_arg: Option<&str>,
) -> Result<Value, CliError> {
    // Reject Full access modes up front before inspecting projects or launching processes.
    if let Some(raw_mode) = mode_arg {
        let _ = modes::check_requested_cli_mode(agent, raw_mode)?;
    }

    let project_path = resolve_local_project(path, resume, workspace, project_arg, true)?;
    let cwd = PathBuf::from(&project_path);
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(CliError::not_found(format!(
            "Project directory \"{project_path}\" does not exist."
        )));
    }

    let agents_frame = load_agents_frame(local, path)?;
    let agent_row = agents_frame["agents"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"].as_str() == Some(agent)))
        .ok_or_else(|| {
            CliError::not_found(format!(
                "No agent {agent} can be started here. Run `kettu agents list` to see available agents."
            ))
        })?;
    let agent_status = map_local_agent_status(agent_row["state"].as_str());
    if agent_status == "not_installed" {
        let name = agent_row["name"].as_str().unwrap_or(agent);
        return Err(CliError::not_allowed(format!(
            "{name} is not installed on this computer. Run `kettu agents list` to see available agents."
        )));
    }
    if agent_status == "failed" {
        let name = agent_row["name"].as_str().unwrap_or(agent);
        return Err(CliError::unavailable(format!(
            "{name} is currently unavailable."
        )));
    }

    let offered_modes = agent_row["modes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let configured_start_mode = local
        .raw
        .pointer(&format!("/agents/{agent}/startMode"))
        .and_then(Value::as_str)
        .or_else(|| agent_row["mode"].as_str());
    let (effective_mode, mode_lowered) =
        modes::resolve_cli_start_mode(agent, mode_arg, configured_start_mode, offered_modes)?;

    let effective_model = model_arg
        .map(str::to_owned)
        .or_else(|| agent_row["model"].as_str().map(str::to_owned));
    let effective_effort = effort_arg.map(str::to_owned);

    // Preflight turn launch before persisting any session record.
    let (turn, routes) = prepare_cli_turn(
        local,
        path,
        agent,
        cwd.clone(),
        None,
        effective_model.clone(),
        effective_mode.clone(),
        effective_effort.clone(),
        prompt,
    )?;

    let session_id =
        store::new_uuid_v4().map_err(|_| CliError::internal("Could not allocate session id."))?;
    let now = now_ms();
    let title = title_arg
        .map(str::to_owned)
        .unwrap_or_else(|| derive_fallback_title(prompt));

    let mut config_map = serde_json::Map::new();
    if let Some(m) = &turn.model {
        config_map.insert("model".to_owned(), json!(m));
    }
    if let Some(m) = &turn.mode {
        config_map.insert("mode".to_owned(), json!(m));
    }
    if let Some(e) = &turn.effort {
        config_map.insert("thought_level".to_owned(), json!(e));
    }

    let mut row = json!({
        "id": session_id,
        "agentId": agent,
        "acpSessionId": "",
        "projectPath": project_path,
        "title": title,
        "createdAt": now.max(0),
        "updatedAt": now.max(0),
        "lastViewedAt": now.max(0),
        "parentId": Value::Null,
        "origin": "user",
        "startedBy": CLI_AGENTS_STARTER,
        "description": Value::Null,
        "branch": Value::Null,
    });
    if title_arg.is_some() {
        row["titleSource"] = json!("given");
    }
    if !config_map.is_empty() {
        row["config"] = Value::Object(config_map.clone());
    }

    let (mode_val, model_val, effort_val) = store::extract_named_options(
        path,
        agent,
        (!config_map.is_empty()).then_some(&config_map),
        Some(&agents_frame),
    );

    let generation = local.cli.next_gen()?;
    store::append_cli_session(path, row)
        .map_err(|_| CliError::internal("Failed to persist CLI session in profile."))?;
    let driver = CliDriver::spawn(
        path,
        turn,
        routes,
        session_id.clone(),
        generation,
        local.turns.wake.clone(),
    )
    .map_err(|code| map_launch_error(code, agent))?;

    let live = CliSession {
        id: session_id.clone(),
        agent_id: agent.to_owned(),
        project_path: project_path.clone(),
        cwd,
        title: title.clone(),
        acp_session_id: None,
        mode: mode_val.clone(),
        model: model_val.clone(),
        effort: effort_val.clone(),
        status: "running",
        error: None,
        held: false,
        permission_count: 0,
        created_at: now,
        updated_at: now,
        turns: vec![LiveTurn::new(1, agent.to_owned(), prompt.to_owned())],
        queue: VecDeque::new(),
        interrupted_for_next: false,
        driver: Some(driver),
    };
    local.cli.sessions.insert(session_id.clone(), live);

    Ok(json!({
        "id": session_id,
        "turn": 1,
        "title": title,
        "agent": agent,
        "status": "running",
        "sessionStatus": "running",
        "projectPath": project_path,
        "mode": mode_val.as_ref().map(store::NamedValue::to_json).unwrap_or(Value::Null),
        "model": model_val.as_ref().map(store::NamedValue::to_json).unwrap_or(Value::Null),
        "effort": effort_val.as_ref().map(store::NamedValue::to_json).unwrap_or(Value::Null),
        "held": false,
        "modeLowered": mode_lowered,
        "hostId": Value::Null,
        "hostName": Value::Null,
    }))
}

fn finish_steer(
    state: &mut State,
    session: &str,
    generation: u64,
    accepted: bool,
    resume: &Resume,
    responses: &Sender<Event>,
) -> ResultOf<()> {
    let Some(live) = state.sessions.get_mut(session) else {
        return Ok(());
    };
    let Some(driver) = live.driver.as_mut().filter(|d| d.generation == generation) else {
        return Ok(());
    };
    let Some(pending) = driver.pending_steer.take() else {
        return Ok(());
    };
    if !accepted {
        let _ = pending.reply.try_send(Err(CliError::busy(
            "Codex did not accept the message. Retry when ready or send without --now to queue it.",
        )));
        return Ok(());
    }
    if let Some(current) = live.turns.last_mut() {
        current.push_steer(&pending.prompt);
    }
    live.updated_at = now_ms();
    if let Some(log) = &mut driver.transcript
        && let Err(reason) = log.steered(&pending.prompt, session, resume, responses)
    {
        let _ = pending.reply.try_send(Err(CliError::internal(
            "Codex accepted the message but the session history could not be updated.",
        )));
        return Err(reason);
    }
    let _ = pending.reply.try_send(Ok(json!({
        "id": session,
        "delivered": "steered",
        "turn": pending.turn,
        "hostId": Value::Null,
        "hostName": Value::Null,
    })));
    Ok(())
}

fn local_send(
    local: &mut Local,
    path: &Path,
    id: &str,
    prompt: &str,
    now_flag: bool,
) -> Result<Delivery, CliError> {
    let owned = require_local_owned_session(local, path, id)?;
    let stored_all = store::load_sessions(path)
        .map_err(|_| CliError::internal("Failed to read session index."))?;
    let (session_id, stored) = match owned {
        OwnedSessionRef::Live(sid) => {
            let stored = stored_all.into_iter().find(|s| s.id == sid);
            (sid, stored)
        }
        OwnedSessionRef::Stored(s) => (s.id.clone(), Some(s)),
    };
    if stored.as_ref().is_some_and(|s| s.archived) {
        return Err(CliError::not_allowed(
            "Cannot send a message to an archived session.",
        ));
    }
    if local.turns.owns(&session_id) {
        return Err(CliError::busy(
            "Session is currently driven interactively in Oinas.",
        ));
    }

    let agents_frame = load_agents_frame(local, path).ok();
    let before_turns = {
        let live = local.cli.sessions.get(&session_id);
        let (turns, _, _, _) =
            merged_turns(local, path, stored.as_ref(), live, agents_frame.as_ref());
        turns.len() as u64
    };

    // Active live CLI session: steer, interrupt, or queue.
    if let Some(live) = local.cli.sessions.get_mut(&session_id)
        && live.is_running()
    {
        if now_flag {
            if modes::harness_of(&live.agent_id) == "codex"
                && let Some(driver) = &mut live.driver
            {
                let number = live
                    .turns
                    .last()
                    .map_or(before_turns.max(1), |turn| turn.number);
                return driver.steer(prompt, number);
            }
            live.queue.push_front(prompt.to_owned());
            live.interrupted_for_next = true;
            if let Some(driver) = &mut live.driver {
                driver.stop();
            }
            let turn = before_turns + 1;
            return Ok(Delivery::Immediate(json!({
                "id": session_id,
                "delivered": "interrupted",
                "turn": turn,
                "hostId": Value::Null,
                "hostName": Value::Null,
            })));
        }
        live.queue.push_back(prompt.to_owned());
        let pending = live.queue.len() as u64;
        let turn = before_turns + pending;
        return Ok(Delivery::Immediate(json!({
            "id": session_id,
            "delivered": "queued",
            "turn": turn,
            "hostId": Value::Null,
            "hostName": Value::Null,
        })));
    }

    // Idle CLI session (live or persisted): preflight and start the next turn.
    let (
        agent_id,
        project_path,
        cwd,
        title,
        resume_acp,
        mode_val,
        model_val,
        effort_val,
        created_at,
    ) = if let Some(live) = local.cli.sessions.get(&session_id) {
        (
            live.agent_id.clone(),
            live.project_path.clone(),
            live.cwd.clone(),
            live.title.clone(),
            live.acp_session_id.clone().or_else(|| {
                stored
                    .as_ref()
                    .and_then(|s| (!s.acp_session_id.is_empty()).then(|| s.acp_session_id.clone()))
            }),
            live.mode.clone(),
            live.model.clone(),
            live.effort.clone(),
            live.created_at,
        )
    } else {
        let s = stored.as_ref().ok_or_else(|| {
            CliError::not_found(format!("Session \"{session_id}\" was not found."))
        })?;
        let (mode_v, model_v, effort_v) = store::extract_named_options(
            path,
            &s.agent_id,
            s.config.as_ref(),
            agents_frame.as_ref(),
        );
        (
            s.agent_id.clone(),
            s.project_path.clone(),
            PathBuf::from(s.effective_cwd()),
            s.display_title(),
            (!s.acp_session_id.is_empty()).then(|| s.acp_session_id.clone()),
            mode_v,
            model_v,
            effort_v,
            s.created_at,
        )
    };

    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(CliError::unavailable(format!(
            "Session workspace \"{}\" is unavailable.",
            cwd.display()
        )));
    }
    // Enforce CLI ceiling on follow-up turns even if a persisted config carried a wider mode.
    let safe_mode = match mode_val.as_ref().map(|m| m.id.as_str()) {
        mode => modes::resolve_cli_start_mode(&agent_id, None, mode, &[])?.0,
    };
    let (turn, routes) = prepare_cli_turn(
        local,
        path,
        &agent_id,
        cwd.clone(),
        resume_acp.clone(),
        model_val.as_ref().map(|m| m.id.clone()),
        safe_mode,
        effort_val.as_ref().map(|e| e.id.clone()),
        prompt,
    )?;

    let generation = local.cli.next_gen()?;
    let driver = CliDriver::spawn(
        path,
        turn,
        routes,
        session_id.clone(),
        generation,
        local.turns.wake.clone(),
    )
    .map_err(|code| map_launch_error(code, &agent_id))?;

    let now = now_ms();
    let next_turn_num = before_turns + 1;
    let _ = store::touch_cli_session(path, &session_id, now, None, Some(None));

    if let Some(live) = local.cli.sessions.get_mut(&session_id) {
        live.status = "running";
        live.error = None;
        live.permission_count = 0;
        live.updated_at = now;
        live.interrupted_for_next = false;
        live.turns
            .push(LiveTurn::new(next_turn_num, agent_id, prompt.to_owned()));
        live.driver = Some(driver);
    } else {
        local.cli.sessions.insert(
            session_id.clone(),
            CliSession {
                id: session_id.clone(),
                agent_id: agent_id.clone(),
                project_path,
                cwd,
                title,
                acp_session_id: resume_acp,
                mode: mode_val,
                model: model_val,
                effort: effort_val,
                status: "running",
                error: None,
                held: false,
                permission_count: 0,
                created_at,
                updated_at: now,
                turns: vec![LiveTurn::new(next_turn_num, agent_id, prompt.to_owned())],
                queue: VecDeque::new(),
                interrupted_for_next: false,
                driver: Some(driver),
            },
        );
    }

    Ok(Delivery::Immediate(json!({
        "id": session_id,
        "delivered": "sent",
        "turn": next_turn_num,
        "hostId": Value::Null,
        "hostName": Value::Null,
    })))
}

fn evaluate_local_wait(
    local: &Local,
    path: &Path,
    session_id: &str,
    target_turn: Option<u64>,
) -> Result<WaitEval, CliError> {
    let live = local.cli.sessions.get(session_id);
    let stored = store::load_sessions(path)
        .ok()
        .and_then(|rows| rows.into_iter().find(|s| s.id == session_id));

    if live.is_none() && stored.is_none() {
        return Ok(WaitEval::Done(json!({
            "id": session_id,
            "status": "error",
            "sessionStatus": Value::Null,
            "turn": target_turn,
            "totalTurns": 0,
            "permissionCount": 0,
            "held": false,
            "reply": Value::Null,
            "error": format!("Session \"{session_id}\" was removed or not found."),
            "updatedAt": store::iso_utc(now_ms()),
            "hostId": Value::Null,
            "hostName": Value::Null,
        })));
    }
    if live.is_none()
        && let Some(s) = &stored
        && s.started_by.as_deref() != Some(CLI_AGENTS_STARTER)
    {
        return Err(CliError::not_allowed(OWNERSHIP_DENIED_MESSAGE));
    }

    let agents_frame = load_agents_frame(local, path).ok();
    let (turns, _, _, _) = merged_turns(local, path, stored.as_ref(), live, agents_frame.as_ref());
    let total_turns = turns.len() as u64;
    let held = live.map_or_else(
        || stored.as_ref().is_some_and(|s| s.held_outside),
        |l| l.held,
    );
    let worktree_gone = stored.as_ref().is_some_and(|s| s.worktree_gone);
    let raw_error = live
        .and_then(|l| l.error.clone())
        .or_else(|| stored.as_ref().and_then(|s| s.error.clone()));
    let session_status = if let Some(l) = live {
        l.status
    } else if local.turns.owns(session_id) {
        "running"
    } else if raw_error.is_some() {
        "failed"
    } else {
        "ready"
    };
    let permission_count = live.map_or_else(
        || {
            let n = stored.as_ref().map_or(0, |s| s.permission_count);
            if n > 0 {
                n
            } else if session_status == "awaiting_permission" {
                1
            } else {
                0
            }
        },
        |l| l.permission_count,
    );
    let awaiting_permission = session_status == "awaiting_permission" || permission_count > 0;
    let is_working = is_working_status(session_status);
    let is_error = is_error_status(session_status) || worktree_gone;
    let pending_count = live.map_or_else(
        || stored.as_ref().map_or(0, |s| s.queue_len),
        |l| l.queue.len(),
    );
    let error_text = raw_error.or_else(|| {
        if session_status == "auth_required" {
            Some("Agent authentication required.".to_owned())
        } else if worktree_gone {
            Some("Session worktree was removed.".to_owned())
        } else {
            None
        }
    });
    let updated_at = store::iso_utc(
        live.map(|l| l.updated_at)
            .into_iter()
            .chain(stored.as_ref().map(|s| s.updated_at))
            .max()
            .unwrap_or_else(now_ms),
    );

    let reply_for = |turn_num: Option<u64>| -> Option<String> {
        if let Some(num) = turn_num
            && num < total_turns
        {
            if let Some(l) = live
                && let Some(rep) = l.reply_for_turn(num)
            {
                return Some(rep);
            }
            if let Some(found) = turns.iter().find(|t| t.number == num) {
                return found
                    .reply
                    .clone()
                    .or_else(|| (!found.assistant.is_empty()).then(|| found.assistant.clone()));
            }
        }
        if let Some(latest) = latest_turn_reply_from(&turns, live) {
            return Some(latest);
        }
        if let Some(num) = turn_num
            && num <= total_turns
            && let Some(found) = turns.iter().find(|t| t.number == num)
        {
            return found
                .reply
                .clone()
                .or_else(|| (!found.assistant.is_empty()).then(|| found.assistant.clone()));
        }
        None
    };

    Ok(decide_wait_outcome(WaitDecisionInput {
        id: session_id,
        session_status,
        target_turn,
        total_turns,
        held,
        permission_count,
        awaiting_permission,
        is_working,
        is_error,
        pending_count,
        error_text,
        updated_at,
        host_id: None,
        host_name: None,
        reply_for: &reply_for,
    }))
}

fn local_wait(
    local: &mut Local,
    path: &Path,
    id: &str,
    target_turn: Option<u64>,
    timeout_sec: f64,
    reply: Sender<DispatchReply>,
) {
    let owned = match require_local_owned_session(local, path, id) {
        Ok(owned) => owned,
        Err(err) => {
            let (status, body) = err.into_response();
            let _ = reply.try_send(DispatchReply::Ready(status, body));
            return;
        }
    };
    let session_id = match owned {
        OwnedSessionRef::Live(sid) => sid,
        OwnedSessionRef::Stored(s) => s.id,
    };

    match evaluate_local_wait(local, path, &session_id, target_turn) {
        Ok(WaitEval::Done(result)) => {
            let (status, body) = ok_response(result);
            let _ = reply.try_send(DispatchReply::Ready(status, body));
            return;
        }
        Err(err) => {
            let (status, body) = err.into_response();
            let _ = reply.try_send(DispatchReply::Ready(status, body));
            return;
        }
        Ok(WaitEval::Pending(_)) => {}
    }

    // Prune closed waiters before checking capacity.
    local.cli.waiters.retain(|_, w| !w.reply.is_closed());
    if local.cli.waiters.len() >= MAX_WAITERS {
        let (status, body) =
            CliError::unavailable("Too many concurrent CLI wait requests are active.")
                .into_response();
        let _ = reply.try_send(DispatchReply::Ready(status, body));
        return;
    }

    let timeout_ms = (timeout_sec * 1000.0).round().max(1.0) as i64;
    let deadline_ms = now_ms().saturating_add(timeout_ms);
    let waiter_id = local.cli.next_waiter_id();
    local.cli.waiters.insert(
        waiter_id,
        Waiter {
            id: waiter_id,
            session_id,
            target_turn,
            deadline_ms,
            reply,
        },
    );
    let delay = (timeout_ms as u64).min(WAIT_POLL_MS);
    schedule_wait_check(local.turns.wake.clone(), waiter_id, delay);
}

fn handle_wait_check(local: &mut Local, path: &Path, waiter_id: u64) {
    let Some(waiter) = local.cli.waiters.get(&waiter_id) else {
        return;
    };
    if waiter.reply.is_closed() {
        local.cli.waiters.remove(&waiter_id);
        return;
    }
    if !cli_enabled(&local.raw) {
        if let Some(w) = local.cli.waiters.remove(&waiter_id) {
            let (status, body) = CliError::disabled().into_response();
            let _ = w.reply.try_send(DispatchReply::Ready(status, body));
        }
        return;
    }
    let session_id = waiter.session_id.clone();
    let target_turn = waiter.target_turn;
    let deadline_ms = waiter.deadline_ms;

    match evaluate_local_wait(local, path, &session_id, target_turn) {
        Ok(WaitEval::Done(result)) => {
            if let Some(w) = local.cli.waiters.remove(&waiter_id) {
                let (status, body) = ok_response(result);
                let _ = w.reply.try_send(DispatchReply::Ready(status, body));
            }
        }
        Ok(WaitEval::Pending(mut snapshot)) => {
            let remaining = deadline_ms.saturating_sub(now_ms());
            if remaining <= 0 {
                if let Some(w) = local.cli.waiters.remove(&waiter_id) {
                    let stored = store::load_sessions(path)
                        .ok()
                        .and_then(|rows| rows.into_iter().find(|s| s.id == session_id));
                    let live = local.cli.sessions.get(&session_id);
                    let agents_frame = load_agents_frame(local, path).ok();
                    let (turns, _, _, _) =
                        merged_turns(local, path, stored.as_ref(), live, agents_frame.as_ref());
                    snapshot["reply"] = latest_turn_reply_from(&turns, live)
                        .map(Value::from)
                        .unwrap_or(Value::Null);
                    let (status, body) = ok_response(snapshot);
                    let _ = w.reply.try_send(DispatchReply::Ready(status, body));
                }
            } else {
                let next_delay = (remaining as u64).min(WAIT_POLL_MS);
                schedule_wait_check(local.turns.wake.clone(), waiter_id, next_delay);
            }
        }
        Err(err) => {
            if let Some(w) = local.cli.waiters.remove(&waiter_id) {
                let (status, body) = err.into_response();
                let _ = w.reply.try_send(DispatchReply::Ready(status, body));
            }
        }
    }
}

fn notify_waiters_for_session(local: &mut Local, path: &Path, session_id: &str) {
    let ids: Vec<u64> = local
        .cli
        .waiters
        .values()
        .filter(|w| w.session_id == session_id)
        .map(|w| w.id)
        .collect();
    for waiter_id in ids {
        let Some(waiter) = local.cli.waiters.get(&waiter_id) else {
            continue;
        };
        if waiter.reply.is_closed() {
            local.cli.waiters.remove(&waiter_id);
            continue;
        }
        let target_turn = waiter.target_turn;
        match evaluate_local_wait(local, path, session_id, target_turn) {
            Ok(WaitEval::Done(result)) => {
                if let Some(w) = local.cli.waiters.remove(&waiter_id) {
                    let (status, body) = ok_response(result);
                    let _ = w.reply.try_send(DispatchReply::Ready(status, body));
                }
            }
            Ok(WaitEval::Pending(_)) => {}
            Err(err) => {
                if let Some(w) = local.cli.waiters.remove(&waiter_id) {
                    let (status, body) = err.into_response();
                    let _ = w.reply.try_send(DispatchReply::Ready(status, body));
                }
            }
        }
    }
}

fn handle_turn_event(
    local: &mut Local,
    path: &Path,
    session_id: &str,
    generation: u64,
    event: RuntimeEvent,
) {
    let mut should_notify = false;
    {
        let Some(session) = local.cli.sessions.get_mut(session_id) else {
            return;
        };
        if session.active_generation() != Some(generation) {
            return;
        }
        session.updated_at = now_ms();
        match event {
            RuntimeEvent::Session(acp_id) => {
                if !acp_id.trim().is_empty() {
                    session.acp_session_id = Some(acp_id);
                }
            }
            RuntimeEvent::Text(delta) => {
                if let Some(turn) = session.turns.last_mut() {
                    turn.push_text(&delta);
                }
            }
            RuntimeEvent::Tool { title, status, .. } => {
                if let Some(turn) = session.turns.last_mut() {
                    turn.push_step(format!("[tool: {title} ({status})]"));
                }
            }
            RuntimeEvent::Permission { .. } => {
                session.permission_count = session.permission_count.saturating_add(1);
                session.status = "awaiting_permission";
                should_notify = true;
            }
            RuntimeEvent::Reasoning(_)
            | RuntimeEvent::BoardUpdate(_)
            | RuntimeEvent::SteerResult(_)
            | RuntimeEvent::FileChanges { .. }
            | RuntimeEvent::TurnRef(_)
            | RuntimeEvent::Usage(_) => {}
        }
    }
    if should_notify {
        notify_waiters_for_session(local, path, session_id);
    }
}

fn handle_turn_ended(
    local: &mut Local,
    path: &Path,
    session_id: &str,
    generation: u64,
    outcome: ResultOf<RuntimeOutcome>,
) {
    let next_prompt = {
        let Some(session) = local.cli.sessions.get_mut(session_id) else {
            return;
        };
        if session.active_generation() != Some(generation) {
            return;
        }
        session.driver.take();
        if let Some(turn) = session.turns.last_mut() {
            turn.flush_text_block();
        }
        let now = now_ms();
        session.updated_at = now;
        let advance = match outcome {
            Ok(RuntimeOutcome::Completed) => {
                session.status = "ready";
                session.error = None;
                session.permission_count = 0;
                true
            }
            Ok(RuntimeOutcome::Cancelled) if session.interrupted_for_next => {
                session.interrupted_for_next = false;
                session.status = "ready";
                session.error = None;
                session.permission_count = 0;
                true
            }
            Ok(RuntimeOutcome::Cancelled) => {
                session.status = "ready";
                session.permission_count = 0;
                false
            }
            Err(reason) => {
                session.status = if reason == "auth_required" {
                    "auth_required"
                } else {
                    "failed"
                };
                session.error = Some(reason.to_owned());
                session.permission_count = 0;
                false
            }
        };
        let err_ref = session.error.as_deref();
        let _ = store::touch_cli_session(path, session_id, now, None, Some(err_ref));
        if advance && cli_enabled(&local.raw) {
            session.queue.pop_front()
        } else {
            None
        }
    };

    if let Some(prompt) = next_prompt
        && let Err(err) = start_queued_cli_turn(local, path, session_id, &prompt)
    {
        let now = now_ms();
        if let Some(session) = local.cli.sessions.get_mut(session_id) {
            session.status = "failed";
            session.error = Some(err.message.clone());
            session.updated_at = now;
        }
        let _ = store::touch_cli_session(path, session_id, now, None, Some(Some(&err.message)));
    }
    notify_waiters_for_session(local, path, session_id);
}

fn start_queued_cli_turn(
    local: &mut Local,
    path: &Path,
    session_id: &str,
    prompt: &str,
) -> Result<(), CliError> {
    let (agent_id, cwd, resume_acp, model, mode, effort, next_num) = {
        let Some(live) = local.cli.sessions.get(session_id) else {
            return Ok(());
        };
        let safe_mode = match live.mode.as_ref().map(|m| m.id.as_str()) {
            mode => modes::resolve_cli_start_mode(&live.agent_id, None, mode, &[])?.0,
        };
        (
            live.agent_id.clone(),
            live.cwd.clone(),
            live.acp_session_id.clone(),
            live.model.as_ref().map(|m| m.id.clone()),
            safe_mode,
            live.effort.as_ref().map(|e| e.id.clone()),
            live.turns.last().map_or(1, |t| t.number + 1),
        )
    };
    let (turn, routes) = prepare_cli_turn(
        local, path, &agent_id, cwd, resume_acp, model, mode, effort, prompt,
    )?;
    let generation = local.cli.next_gen()?;
    let driver = CliDriver::spawn(
        path,
        turn,
        routes,
        session_id.to_owned(),
        generation,
        local.turns.wake.clone(),
    )
    .map_err(|code| map_launch_error(code, &agent_id))?;
    if let Some(live) = local.cli.sessions.get_mut(session_id) {
        live.status = "running";
        live.error = None;
        live.permission_count = 0;
        live.updated_at = now_ms();
        live.turns
            .push(LiveTurn::new(next_num, agent_id, prompt.to_owned()));
        live.driver = Some(driver);
    }
    Ok(())
}
