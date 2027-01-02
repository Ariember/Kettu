//! Native Codex `app-server` JSON-RPC 2.0 protocol driver.
//!
//! Drives a single supervised `codex app-server` turn over `runtime::Channel`
//! without spawning subprocesses, inventing MCP tools, widening permissions,
//! or retrying after turn side effects. Mirrors `src/agent-host/codex/`.

mod approvals;
mod config;
mod mapper;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::{Channel, DriverResult, Event, Input, Outcome, Turn};
use approvals::ApprovalHandler;
use config::CodexMode;
use mapper::Mapper;

const APP_VERSION: &str = match option_env!("KETTU_APP_VERSION") {
    Some(version) => version,
    None => env!("CARGO_PKG_VERSION"),
};

const OPTED_OUT_NOTIFICATIONS: &[&str] = &["turn/moderationMetadata"];

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const TURN_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(300);
const CANCEL_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

const MAX_HANDSHAKE_FRAMES: usize = 512;
const MAX_TURN_FRAMES: usize = 200_000;
const MAX_PENDING_APPROVALS: usize = 16;
const MAX_CANCEL_DRAIN_FRAMES: usize = 256;

const ERR_AUTH_REQUIRED: i64 = -32000;
const ERR_RESOURCE_NOT_FOUND: i64 = -32002;
const ERR_METHOD_NOT_FOUND: i64 = -32601;

/// Strict safe preflight deciding whether `run` can handle `turn` natively.
/// The caller validates mode, payload and process arguments before spawning.
pub(super) fn supports(turn: &Turn) -> bool {
    config::supports_turn(turn)
}

pub(super) fn validate(turn: &Turn) -> DriverResult<()> {
    if config::is_codex_slash_command(&turn.text) {
        return Err("unsupported_command");
    }
    if turn
        .mode
        .as_deref()
        .is_some_and(|mode| config::mode_of(mode).is_none())
    {
        return Err("unsupported_mode");
    }
    if config::build_mcp_servers(&turn.mcp_servers).is_none() {
        return Err("invalid_mcp_server");
    }
    supports(turn).then_some(()).ok_or("invalid_turn")
}

/// Drives one Codex `app-server` turn over `channel`.
///
/// Expected supervised process args: `["app-server"]` (validated by `supports`).
pub(super) fn run(turn: &Turn, channel: &mut dyn Channel) -> DriverResult<Outcome> {
    run_after(turn, channel, None)
}

pub(super) fn run_after(
    turn: &Turn,
    channel: &mut dyn Channel,
    previous: Option<&str>,
) -> DriverResult<Outcome> {
    validate(turn)?;

    let cwd = turn.cwd.to_str().ok_or("invalid_project_path")?;
    let mode = match turn.mode.as_deref() {
        Some(raw) => Some(config::mode_of(raw).ok_or("unsupported_mode")?),
        None => None,
    };
    let mcp = config::build_mcp_servers(&turn.mcp_servers).ok_or("invalid_mcp_server")?;
    let mut state = DriverState::new(mcp.dynamic_names.clone());

    // 1. Initialize handshake & minimum Codex CLI version floor check.
    let init_id = state.send_request(
        channel,
        "initialize",
        Some(json!({
            "clientInfo": {
                "name": "Oinas",
                "title": "Oinas",
                "version": APP_VERSION,
            },
            "capabilities": {
                "experimentalApi": true,
                "requestAttestation": false,
                "optOutNotificationMethods": OPTED_OUT_NOTIFICATIONS,
            },
        })),
    )?;
    let init_result = match state.await_handshake_response(channel, init_id)? {
        HandshakeReply::Result(val) => val,
        HandshakeReply::Error(err) => {
            return if err.is_auth() {
                Err("auth_required")
            } else {
                Err("rpc_error")
            };
        }
        HandshakeReply::Cancelled => return Ok(Outcome::Cancelled),
    };
    if let Some(ua) = init_result.get("userAgent").and_then(Value::as_str)
        && let Some(version) = config::parse_user_agent_version(ua)
        && !config::version_meets_floor(&version, config::CODEX_MIN_VERSION)
    {
        return Err("unsupported_version");
    }

    state.send_notification(channel, "initialized", None)?;

    // An explicitly bound route uses only its own credentials.
    if turn.provider.is_none() {
        let account_id = state.send_request(
            channel,
            "account/read",
            Some(json!({ "refreshToken": false })),
        )?;
        match state.await_handshake_response(channel, account_id)? {
            HandshakeReply::Result(val) => {
                let requires_auth = val
                    .get("requiresOpenaiAuth")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let has_account = val.get("account").is_some_and(|a| !a.is_null());
                if requires_auth && !has_account {
                    return Err("auth_required");
                }
            }
            HandshakeReply::Error(err) => {
                if err.is_auth() {
                    return Err("auth_required");
                }
                if err.code != ERR_METHOD_NOT_FOUND {
                    return Err("rpc_error");
                }
            }
            HandshakeReply::Cancelled => return Ok(Outcome::Cancelled),
        }
    }

    // 3. Open or resume the Codex thread and publish its id for persistence.
    let thread_config = config::build_thread_config(cwd, &mcp);
    let model = turn
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effort = turn
        .effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (thread_method, mut thread_params) =
        build_thread_open_params(turn.resume.as_deref(), cwd, mode, model, thread_config);
    let _lease = turn
        .provider
        .as_ref()
        .map(|provider| provider.configure(&mut thread_params))
        .transpose()?;
    let (thread_method, thread_params) = if let Some(previous) = previous {
        let mut fork = thread_params;
        fork["lastTurnId"] = json!(previous);
        fork["ephemeral"] = json!(false);
        ("thread/fork", fork)
    } else {
        (thread_method, thread_params)
    };
    let expected_provider = thread_params["modelProvider"].as_str().map(str::to_owned);
    let thread_req_id = state.send_request(channel, thread_method, Some(thread_params))?;
    let thread_result = match state.await_handshake_response(channel, thread_req_id)? {
        HandshakeReply::Result(val) => val,
        HandshakeReply::Error(err) => return Err(classify_thread_error(&err)),
        HandshakeReply::Cancelled => return Ok(Outcome::Cancelled),
    };

    // A server may ignore a provider override, especially when resuming a
    // thread. Verify the route before publishing the thread or sending input.
    if let Some(expected) = expected_provider {
        let reported = [
            &thread_result["modelProvider"],
            &thread_result["thread"]["modelProvider"],
        ];
        if reported.iter().all(|v| v.is_null())
            || reported
                .iter()
                .any(|v| !v.is_null() && v.as_str().map(str::trim) != Some(expected.as_str()))
        {
            return Err("invalid_response");
        }
    }
    if turn.provider.is_none()
        && [
            &thread_result["modelProvider"],
            &thread_result["thread"]["modelProvider"],
        ]
        .iter()
        .any(|v| v.as_str().is_some_and(|id| id.trim().starts_with("kettu_")))
    {
        return Err("provider_mismatch");
    }
    let thread_id = thread_result
        .get("thread")
        .and_then(|t| t.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("invalid_response")?
        .to_owned();

    if previous.is_some() && turn.resume.as_ref() == Some(&thread_id) {
        return Err("invalid_response");
    }
    let sandbox_constrained = is_sandbox_constrained(mode, &thread_result);
    state.thread_id = Some(thread_id.clone());
    channel.emit(Event::Session(thread_id.clone()))?;

    // 4. Start the turn. Never retry after dispatching `turn/start`.
    let turn_params =
        build_turn_start_params(&thread_id, turn, mode, sandbox_constrained, model, effort);
    let turn_start_req_id = state.send_request(channel, "turn/start", Some(turn_params))?;

    // 5. Stream deltas, tool updates, approvals, usage, and cancellation until completion.
    state.drive_turn(channel, turn_start_req_id)
}

fn build_thread_open_params(
    resume: Option<&str>,
    cwd: &str,
    mode: Option<CodexMode>,
    model: Option<&str>,
    thread_config: Value,
) -> (&'static str, Value) {
    let mut params = Map::new();
    params.insert("cwd".to_owned(), Value::String(cwd.to_owned()));
    params.insert("config".to_owned(), thread_config);

    if let Some(m) = mode {
        params.insert(
            "approvalPolicy".to_owned(),
            Value::String(m.approval_policy.to_owned()),
        );
        params.insert(
            "approvalsReviewer".to_owned(),
            Value::String(m.approvals_reviewer.to_owned()),
        );
        params.insert(
            "sandbox".to_owned(),
            Value::String(m.sandbox_mode.to_owned()),
        );
    }
    if let Some(model_id) = model {
        params.insert("model".to_owned(), Value::String(model_id.to_owned()));
    }

    if let Some(thread_id) = resume.map(str::trim).filter(|s| !s.is_empty()) {
        params.insert("threadId".to_owned(), Value::String(thread_id.to_owned()));
        params.insert("excludeTurns".to_owned(), Value::Bool(true));
        ("thread/resume", Value::Object(params))
    } else {
        params.insert("ephemeral".to_owned(), Value::Bool(false));
        params.insert("experimentalRawEvents".to_owned(), Value::Bool(false));
        ("thread/start", Value::Object(params))
    }
}

fn build_turn_start_params(
    thread_id: &str,
    turn: &Turn,
    mode: Option<CodexMode>,
    sandbox_constrained: bool,
    model: Option<&str>,
    effort: Option<&str>,
) -> Value {
    let mut params = Map::new();
    params.insert("threadId".to_owned(), Value::String(thread_id.to_owned()));
    params.insert(
        "input".to_owned(),
        Value::Array(config::build_user_inputs(turn)),
    );
    params.insert("summary".to_owned(), Value::String("auto".to_owned()));

    if let Some(m) = mode {
        let approval_policy = if sandbox_constrained {
            "on-request"
        } else {
            m.approval_policy
        };
        params.insert(
            "approvalPolicy".to_owned(),
            Value::String(approval_policy.to_owned()),
        );
        params.insert(
            "approvalsReviewer".to_owned(),
            Value::String(m.approvals_reviewer.to_owned()),
        );
        params.insert("sandboxPolicy".to_owned(), m.sandbox_policy());
    }
    if let Some(model_id) = model {
        params.insert("model".to_owned(), Value::String(model_id.to_owned()));
    }
    if let Some(effort_id) = effort {
        params.insert("effort".to_owned(), Value::String(effort_id.to_owned()));
    }

    Value::Object(params)
}

fn is_sandbox_constrained(mode: Option<CodexMode>, thread_result: &Value) -> bool {
    if !mode.is_some_and(CodexMode::is_full_access) {
        return false;
    }
    let approval = thread_result.get("approvalPolicy").and_then(Value::as_str);
    let sandbox_type = thread_result
        .get("sandbox")
        .and_then(Value::as_object)
        .and_then(|s| s.get("type"))
        .and_then(Value::as_str);
    approval == Some("never")
        && sandbox_type.is_some_and(|t| t != "dangerFullAccess" && t != "externalSandbox")
}

struct RpcErrorInfo {
    code: i64,
    message_lower: String,
}

impl RpcErrorInfo {
    fn from_value(err: &Value) -> Self {
        let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32603);
        let message_lower = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        Self {
            code,
            message_lower,
        }
    }

    fn is_auth(&self) -> bool {
        self.code == ERR_AUTH_REQUIRED
            || self.message_lower.contains("unauthorized")
            || self.message_lower.contains("sign in")
            || self.message_lower.contains("token_expired")
            || self.message_lower.contains("token_revoked")
            || self.message_lower.contains("invalid_grant")
    }

    fn is_held_elsewhere(&self) -> bool {
        self.message_lower.contains("already has an active writer")
            || self.message_lower.contains("writer lock")
    }

    fn is_archived(&self) -> bool {
        !self.message_lower.contains("not archived")
            && !self.message_lower.contains("already unarchived")
            && (self.message_lower.contains("is archived")
                || self.message_lower.contains("is already archived")
                || self.message_lower.contains("cannot resume an archived")
                || self.message_lower.contains("cannot resume archived"))
    }

    fn is_not_found(&self) -> bool {
        self.code == ERR_RESOURCE_NOT_FOUND
            || self.message_lower.contains("no rollout found")
            || self.message_lower.contains("thread not loaded")
            || self.message_lower.contains("thread not found")
            || self.message_lower.contains("unknown thread")
    }
}

fn classify_thread_error(err: &RpcErrorInfo) -> &'static str {
    if err.is_auth() {
        "auth_required"
    } else if err.is_held_elsewhere() {
        "session_busy"
    } else if err.is_archived() {
        "session_archived"
    } else if err.is_not_found() {
        "session_not_found"
    } else {
        "rpc_error"
    }
}

enum HandshakeReply {
    Result(Value),
    Error(RpcErrorInfo),
    Cancelled,
}

#[derive(PartialEq)]
enum IdleCheck {
    Pending(u64),
    AwaitingCompletion,
}

struct PendingApproval {
    rpc_id: Value,
    handler: ApprovalHandler,
}

#[cfg(windows)]
fn open_authorization(target: &str) -> bool {
    use std::ptr::null;
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            window: isize,
            action: *const u16,
            file: *const u16,
            args: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }
    let action: Vec<_> = "open".encode_utf16().chain([0]).collect();
    let url: Vec<_> = target.encode_utf16().chain([0]).collect();
    // SAFETY: Both UTF-16 strings are NUL-terminated and live for the call.
    // No shell command, arguments or working directory are supplied.
    unsafe { ShellExecuteW(0, action.as_ptr(), url.as_ptr(), null(), null(), 1) > 32 }
}

#[cfg(not(windows))]
fn open_authorization(_: &str) -> bool {
    false
}

struct DriverState {
    next_id: u64,
    thread_id: Option<String>,
    turn_id: Option<String>,
    cancel_requested: bool,
    interrupt_sent: bool,
    interrupt_req_id: Option<u64>,
    turn_done: Option<DriverResult<Outcome>>,
    turn_error: Option<Value>,
    mapper: Mapper,
    dynamic_mcp_servers: HashSet<String>,
    pending_approvals: HashMap<String, PendingApproval>,
    turn_frames: usize,
    cancel_drain_frames: usize,
}

impl DriverState {
    fn new(dynamic_mcp_servers: HashSet<String>) -> Self {
        Self {
            next_id: 1,
            thread_id: None,
            turn_id: None,
            cancel_requested: false,
            interrupt_sent: false,
            interrupt_req_id: None,
            turn_done: None,
            turn_error: None,
            mapper: Mapper::new(),
            dynamic_mcp_servers,
            pending_approvals: HashMap::new(),
            turn_frames: 0,
            cancel_drain_frames: 0,
        }
    }

    fn send_request(
        &mut self,
        channel: &mut dyn Channel,
        method: &str,
        params: Option<Value>,
    ) -> DriverResult<u64> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        let mut frame = Map::new();
        frame.insert("jsonrpc".to_owned(), Value::String("2.0".to_owned()));
        frame.insert("id".to_owned(), json!(id));
        frame.insert("method".to_owned(), Value::String(method.to_owned()));
        if let Some(p) = params {
            frame.insert("params".to_owned(), p);
        }
        channel.send(Value::Object(frame))?;
        Ok(id)
    }

    fn send_notification(
        &self,
        channel: &mut dyn Channel,
        method: &str,
        params: Option<Value>,
    ) -> DriverResult<()> {
        let mut frame = Map::new();
        frame.insert("jsonrpc".to_owned(), Value::String("2.0".to_owned()));
        frame.insert("method".to_owned(), Value::String(method.to_owned()));
        if let Some(p) = params {
            frame.insert("params".to_owned(), p);
        }
        channel.send(Value::Object(frame))
    }

    fn send_result(
        &self,
        channel: &mut dyn Channel,
        rpc_id: Value,
        result: Value,
    ) -> DriverResult<()> {
        channel.send(json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": result,
        }))
    }

    fn send_error(
        &self,
        channel: &mut dyn Channel,
        rpc_id: Value,
        code: i64,
        message: &str,
    ) -> DriverResult<()> {
        channel.send(json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "error": {
                "code": code,
                "message": message,
            },
        }))
    }

    fn await_handshake_response(
        &mut self,
        channel: &mut dyn Channel,
        expected_id: u64,
    ) -> DriverResult<HandshakeReply> {
        for _ in 0..MAX_HANDSHAKE_FRAMES {
            match channel.recv(RPC_TIMEOUT)? {
                Input::Cancel => return Ok(HandshakeReply::Cancelled),
                Input::Timeout => return Err("rpc_timeout"),
                Input::Closed => return Err("connection_closed"),
                Input::Choice { .. } => {}
                Input::Steer(_) | Input::SteerMedia { .. } => {
                    channel.emit(Event::SteerResult(false))?
                }
                Input::Message(msg) => {
                    let Some(obj) = msg.as_object() else {
                        continue;
                    };
                    if let Some(method) = obj.get("method").and_then(Value::as_str) {
                        if let Some(req_id) = obj.get("id").filter(|v| !v.is_null()).cloned() {
                            self.refuse_server_request(channel, req_id, method)?;
                        }
                        continue;
                    }
                    if obj.get("id").and_then(Value::as_u64) == Some(expected_id) {
                        if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
                            return Ok(HandshakeReply::Error(RpcErrorInfo::from_value(err)));
                        }
                        let result = obj.get("result").cloned().unwrap_or(Value::Null);
                        return Ok(HandshakeReply::Result(result));
                    }
                }
            }
        }
        Err("protocol_limit_exceeded")
    }

    fn drive_turn(
        &mut self,
        channel: &mut dyn Channel,
        turn_start_req_id: u64,
    ) -> DriverResult<Outcome> {
        let mut turn_start_pending = true;
        let mut steering = None;
        let mut idle_check = None;

        while self.turn_done.is_none() {
            if self.turn_frames >= MAX_TURN_FRAMES {
                return Err("protocol_limit_exceeded");
            }
            if self.cancel_requested
                && self.interrupt_sent
                && self.cancel_drain_frames >= MAX_CANCEL_DRAIN_FRAMES
            {
                return Ok(Outcome::Cancelled);
            }

            let timeout = if self.cancel_requested && self.interrupt_sent {
                CANCEL_DRAIN_TIMEOUT
            } else if !self.pending_approvals.is_empty() {
                APPROVAL_TIMEOUT
            } else if turn_start_pending || idle_check.is_some() {
                RPC_TIMEOUT
            } else {
                TURN_IDLE_TIMEOUT
            };

            match channel.recv(timeout)? {
                Input::Message(msg) => {
                    self.turn_frames += 1;
                    if self.cancel_requested && self.interrupt_sent {
                        self.cancel_drain_frames += 1;
                    }
                    let Some(obj) = msg.as_object() else {
                        continue;
                    };
                    if let Some(method) = obj.get("method").and_then(Value::as_str) {
                        let params = obj.get("params").unwrap_or(&Value::Null);
                        if let Some(req_id) = obj.get("id").filter(|v| !v.is_null()).cloned() {
                            self.handle_server_request(channel, req_id, method, params)?;
                        } else {
                            self.handle_notification(channel, method, params)?;
                        }
                        // Fresh output or an approval supersedes an in-flight status read.
                        if !self.pending_approvals.is_empty()
                            || (method.starts_with("item/")
                                && params["threadId"].as_str() == self.thread_id.as_deref())
                        {
                            idle_check = None;
                        }
                        continue;
                    }
                    let Some(resp_id) = obj.get("id").and_then(Value::as_u64) else {
                        continue;
                    };
                    if idle_check == Some(IdleCheck::Pending(resp_id)) {
                        idle_check = self.check_thread_status(&msg)?;
                    } else if steering == Some(resp_id) {
                        steering = None;
                        channel.emit(Event::SteerResult(
                            msg["error"].is_null() && msg["result"].is_object(),
                        ))?;
                    } else if turn_start_pending && resp_id == turn_start_req_id {
                        turn_start_pending = false;
                        if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
                            if self.cancel_requested {
                                return Ok(Outcome::Cancelled);
                            }
                            let info = RpcErrorInfo::from_value(err);
                            return if info.is_auth() {
                                Err("auth_required")
                            } else {
                                Err("rpc_error")
                            };
                        }
                        let started_id = obj
                            .get("result")
                            .and_then(|r| r.get("turn"))
                            .and_then(|t| t.get("id"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToOwned::to_owned);
                        if let Some(reference) = &started_id {
                            channel.emit(Event::TurnRef(reference.clone()))?;
                        }
                        if self.turn_id.is_none() {
                            if let Some(tid) = started_id {
                                self.turn_id = Some(tid);
                            } else if self.turn_done.is_none() {
                                return Err("invalid_response");
                            }
                        }
                        if self.cancel_requested && !self.interrupt_sent {
                            self.send_interrupt(channel)?;
                        }
                    } else if self.interrupt_req_id == Some(resp_id) {
                        self.interrupt_req_id = None;
                    }
                }
                command @ (Input::Steer(_) | Input::SteerMedia { .. }) => {
                    if self.cancel_requested || self.turn_id.is_none() || steering.is_some() {
                        channel.emit(Event::SteerResult(false))?;
                    } else {
                        let input = match command {
                            Input::Steer(text) => config::user_inputs(&text, &[], &[]),
                            Input::SteerMedia {
                                text,
                                images,
                                files,
                            } => config::user_inputs(&text, &images, &files),
                            _ => unreachable!(),
                        };
                        let params = json!({"threadId":self.thread_id,"expectedTurnId":self.turn_id,
                            "input":input});
                        steering = Some(self.send_request(channel, "turn/steer", Some(params))?);
                    }
                }
                Input::Choice { request, option } => {
                    if let Some(pending) = self.pending_approvals.remove(&request) {
                        let response = match pending.handler.choose(&option, open_authorization) {
                            Ok(response) => response,
                            Err(reason) => {
                                self.send_result(
                                    channel,
                                    pending.rpc_id,
                                    json!({
                                        "action":"cancel", "content":null, "_meta":null
                                    }),
                                )?;
                                return Err(reason);
                            }
                        };
                        self.send_result(channel, pending.rpc_id, response)?;
                    }
                }
                Input::Cancel => {
                    self.cancel_requested = true;
                    idle_check = None;
                    self.cancel_all_pending_approvals(channel)?;
                    if !self.interrupt_sent && self.turn_id.is_some() {
                        self.send_interrupt(channel)?;
                    }
                }
                Input::Timeout => {
                    if self.cancel_requested {
                        return Ok(Outcome::Cancelled);
                    }
                    if !self.pending_approvals.is_empty() {
                        self.cancel_all_pending_approvals(channel)?;
                        return Err("approval_timeout");
                    }
                    if turn_start_pending {
                        return Err("rpc_timeout");
                    }
                    if idle_check.is_some() {
                        return Err("turn_timeout");
                    }
                    // Long tools and sleeps can be silent. Check the live thread without
                    // replaying the prompt or blocking cancellation and turn notifications.
                    let id = self.send_request(
                        channel,
                        "thread/read",
                        Some(json!({"threadId":self.thread_id,"includeTurns":false})),
                    )?;
                    idle_check = Some(IdleCheck::Pending(id));
                }
                Input::Closed => {
                    return if self.cancel_requested {
                        Ok(Outcome::Cancelled)
                    } else {
                        Err("connection_closed")
                    };
                }
            }
        }

        self.turn_done.take().unwrap_or(Err("turn_failed"))
    }

    fn check_thread_status(&self, response: &Value) -> DriverResult<Option<IdleCheck>> {
        if !response["error"].is_null() {
            return Err(classify_thread_error(&RpcErrorInfo::from_value(
                &response["error"],
            )));
        }
        let thread = &response["result"]["thread"];
        if thread["id"].as_str() != self.thread_id.as_deref() {
            return Err("invalid_response");
        }
        match thread["status"]["type"].as_str() {
            Some("active") => Ok(None),
            // An idle status can precede turn/completed. Only that event settles the turn.
            Some("idle" | "notLoaded" | "systemError") => Ok(Some(IdleCheck::AwaitingCompletion)),
            _ => Err("invalid_response"),
        }
    }

    fn handle_notification(
        &mut self,
        channel: &mut dyn Channel,
        method: &str,
        params: &Value,
    ) -> DriverResult<()> {
        if method == "serverRequest/resolved" {
            if let Some(req_id) = params.get("requestId").filter(|v| !v.is_null()) {
                self.pending_approvals
                    .retain(|_, pending| pending.rpc_id != *req_id);
            }
            return Ok(());
        }

        let Some(our_thread) = self.thread_id.as_deref() else {
            return Ok(());
        };
        let msg_thread = params.get("threadId").and_then(Value::as_str);
        if msg_thread != Some(our_thread) {
            return Ok(());
        }

        match method {
            "error" => {
                let msg_turn = params.get("turnId").and_then(Value::as_str);
                if self.turn_id.is_some()
                    && msg_turn.is_some()
                    && msg_turn != self.turn_id.as_deref()
                {
                    return Ok(());
                }
                let err_val = params.get("error").cloned();
                let will_retry = params.get("willRetry").and_then(Value::as_bool) == Some(true);
                if !will_retry || mapper::is_sign_in_error(err_val.as_ref()) {
                    self.turn_error = err_val;
                } else {
                    self.turn_error = None;
                }
                Ok(())
            }
            "turn/started" => {
                if let Some(turn_obj) = params.get("turn") {
                    let root_id = turn_obj
                        .get("rootTurnId")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            turn_obj
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        });
                    if self.turn_id.is_none()
                        && let Some(tid) = root_id
                    {
                        self.turn_id = Some(tid.to_owned());
                    }
                    if self.cancel_requested && !self.interrupt_sent && self.turn_id.is_some() {
                        self.send_interrupt(channel)?;
                    }
                }
                Ok(())
            }
            "turn/completed" => {
                let Some(turn_obj) = params.get("turn") else {
                    return Ok(());
                };
                let completed_id = turn_obj.get("id").and_then(Value::as_str).unwrap_or("");
                if let Some(expected) = self.turn_id.as_deref()
                    && !completed_id.is_empty()
                    && completed_id != expected
                {
                    return Ok(());
                }
                self.turn_done = Some(self.resolve_turn_completed(turn_obj));
                Ok(())
            }
            _ => {
                for event in self.mapper.handle_notification(method, params) {
                    channel.emit(event)?;
                }
                Ok(())
            }
        }
    }

    fn resolve_turn_completed(&self, turn_obj: &Value) -> DriverResult<Outcome> {
        match turn_obj.get("status").and_then(Value::as_str) {
            Some("completed") => Ok(Outcome::Completed),
            Some("interrupted") => Ok(Outcome::Cancelled),
            Some("failed") => {
                let turn_err = turn_obj.get("error").filter(|v| !v.is_null());
                let saved_err = self.turn_error.as_ref();
                if mapper::is_sign_in_error(saved_err) || mapper::is_sign_in_error(turn_err) {
                    Err("auth_required")
                } else {
                    Err("turn_failed")
                }
            }
            _ => Err("turn_failed"),
        }
    }

    fn handle_server_request(
        &mut self,
        channel: &mut dyn Channel,
        rpc_id: Value,
        method: &str,
        params: &Value,
    ) -> DriverResult<()> {
        let Some(refusal) = approvals::refusal(method) else {
            return self.send_error(channel, rpc_id, ERR_METHOD_NOT_FOUND, "Method not found");
        };

        let msg_thread = params.get("threadId").and_then(Value::as_str);
        if self.thread_id.as_deref().is_none() || msg_thread != self.thread_id.as_deref() {
            return self.send_result(channel, rpc_id, refusal);
        }

        if self.cancel_requested || self.pending_approvals.len() >= MAX_PENDING_APPROVALS {
            return self.send_result(channel, rpc_id, refusal);
        }

        let Some(built) = approvals::build_permission(method, params, &self.dynamic_mcp_servers)
        else {
            return self.send_result(channel, rpc_id, refusal);
        };

        if self
            .pending_approvals
            .values()
            .any(|pending| pending.rpc_id == rpc_id)
        {
            return Err("invalid_request");
        }
        let request_key = if matches!(&built.handler, ApprovalHandler::ElicitationUrl { .. }) {
            // Do not expose the caller's RPC id, or reuse its binding if an
            // earlier request was withdrawn while a click was in flight.
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(|_| "request_failed")?;
            format!("url-{:032x}", u128::from_le_bytes(nonce))
        } else {
            rpc_request_key(&rpc_id)
        };
        if self.pending_approvals.contains_key(&request_key) {
            return Err("invalid_request");
        }
        self.pending_approvals.insert(
            request_key.clone(),
            PendingApproval {
                rpc_id,
                handler: built.handler,
            },
        );
        channel.emit(Event::Permission {
            request: request_key,
            title: built.title,
            detail: built.detail,
            options: built.options,
        })
    }

    fn refuse_server_request(
        &self,
        channel: &mut dyn Channel,
        rpc_id: Value,
        method: &str,
    ) -> DriverResult<()> {
        match approvals::refusal(method) {
            Some(resp) => self.send_result(channel, rpc_id, resp),
            None => self.send_error(channel, rpc_id, ERR_METHOD_NOT_FOUND, "Method not found"),
        }
    }

    fn cancel_all_pending_approvals(&mut self, channel: &mut dyn Channel) -> DriverResult<()> {
        let drained: Vec<PendingApproval> = self
            .pending_approvals
            .drain()
            .map(|(_, pending)| pending)
            .collect();
        for pending in drained {
            let response = pending.handler.respond(None);
            self.send_result(channel, pending.rpc_id, response)?;
        }
        Ok(())
    }

    fn send_interrupt(&mut self, channel: &mut dyn Channel) -> DriverResult<()> {
        let (Some(thread_id), Some(turn_id)) = (self.thread_id.clone(), self.turn_id.clone())
        else {
            return Ok(());
        };
        self.interrupt_sent = true;
        let id = self.send_request(
            channel,
            "turn/interrupt",
            Some(json!({
                "threadId": thread_id,
                "turnId": turn_id,
            })),
        )?;
        self.interrupt_req_id = Some(id);
        Ok(())
    }
}

fn rpc_request_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::path::PathBuf;

    struct ScriptedChannel {
        inputs: VecDeque<Input>,
        sent: Vec<Value>,
        events: Vec<Event>,
        waits: Vec<Duration>,
    }

    impl ScriptedChannel {
        fn new(inputs: Vec<Input>) -> Self {
            Self {
                inputs: inputs.into(),
                sent: Vec::new(),
                events: Vec::new(),
                waits: Vec::new(),
            }
        }
    }

    #[test]
    fn browser_consent_is_private_single_use_and_distinct_from_authentication() {
        let mut state = DriverState::new(HashSet::new());
        state.thread_id = Some("thread".to_owned());
        let mut io = ScriptedChannel::new(vec![]);
        let method = "mcpServer/elicitation/request";
        let mut params = json!({
            "threadId":"thread", "mode":"url", "serverName":"provider",
            "url":"https://example.test/authorize?code=private#fragment",
            "message":"private instructions"
        });
        let request = |state: &mut DriverState, io: &mut ScriptedChannel, params: &Value| {
            state
                .handle_server_request(io, json!("private-id"), method, params)
                .unwrap();
        };
        request(&mut state, &mut io, &params);
        let first = state.pending_approvals.keys().next().unwrap().clone();
        let painted = format!("{:?}", io.events);
        assert!(painted.contains("https://example.test"));
        assert!(!painted.contains("private"));
        assert!(!painted.contains("fragment"));
        assert!(
            state
                .handle_server_request(&mut io, json!("private-id"), method, &params)
                .is_err()
        );
        state
            .handle_notification(
                &mut io,
                "serverRequest/resolved",
                &json!({"requestId":"private-id"}),
            )
            .unwrap();
        request(&mut state, &mut io, &params);
        assert!(!state.pending_approvals.contains_key(&first));
        let handler = state.pending_approvals.drain().next().unwrap().1.handler;
        let accepted = handler
            .choose("open_browser_once", |target| {
                target == params["url"].as_str().unwrap()
            })
            .unwrap();
        assert_eq!(
            accepted,
            json!({"action":"accept","content":null,"_meta":null})
        );
        for option in ["decline", "accept", "allow_always"] {
            let handler = approvals::build_permission(method, &params, &HashSet::new())
                .unwrap()
                .handler;
            let reply = handler
                .choose(option, |_| panic!("unexpected browser launch"))
                .unwrap();
            assert_ne!(reply["action"], "accept");
        }
        let handler = approvals::build_permission(method, &params, &HashSet::new())
            .unwrap()
            .handler;
        assert_eq!(
            handler.choose("open_browser_once", |_| false),
            Err("permission_browser_failed")
        );
        for unsafe_url in [
            "file:///private",
            "https://private@public.test",
            "https://127.1",
            "http://public.test",
            "https://192.168.0.1",
        ] {
            params["url"] = json!(unsafe_url);
            assert!(approvals::build_permission(method, &params, &HashSet::new()).is_none());
        }
    }

    impl Channel for ScriptedChannel {
        fn send(&mut self, frame: Value) -> DriverResult<()> {
            self.sent.push(frame);
            Ok(())
        }

        fn recv(&mut self, timeout: Duration) -> DriverResult<Input> {
            self.waits.push(timeout);
            Ok(self.inputs.pop_front().unwrap_or(Input::Closed))
        }

        fn emit(&mut self, event: Event) -> DriverResult<()> {
            self.events.push(event);
            Ok(())
        }
    }

    fn base_turn() -> Turn {
        Turn {
            agent: "codex".to_owned(),
            program: PathBuf::from("/usr/local/bin/codex"),
            args: vec!["app-server".to_owned()],
            cwd: PathBuf::from("/workspace/repo"),
            resume: None,
            model: Some("gpt-6-sol".to_owned()),
            mode: Some("workspace-write".to_owned()),
            effort: Some("high".to_owned()),
            text: "Explain main.rs".to_owned(),
            images: Vec::new(),
            files: Vec::new(),
            environment: Default::default(),
            provider: None,
            mcp_servers: Vec::new(),
        }
    }

    fn init_ok(id: u64, version: &str) -> Input {
        Input::Message(json!({
            "id": id,
            "result": {
                "userAgent": format!("Oinas/{version} (windows; x86_64)"),
                "codexHome": "/home/user/.codex"
            }
        }))
    }

    fn account_ok(id: u64) -> Input {
        Input::Message(json!({
            "id": id,
            "result": {
                "account": { "type": "chatgpt", "email": "dev@example.com", "planType": "plus" },
                "requiresOpenaiAuth": true
            }
        }))
    }

    fn thread_ok(id: u64, thread_id: &str) -> Input {
        Input::Message(json!({
            "id": id,
            "result": {
                "thread": { "id": thread_id },
                "model": "gpt-6-sol",
                "modelProvider": "openai",
                "serviceTier": null,
                "approvalPolicy": "on-request",
                "approvalsReviewer": "user",
                "sandbox": {
                    "type": "workspaceWrite",
                    "writableRoots": [],
                    "networkAccess": false,
                    "excludeTmpdirEnvVar": false,
                    "excludeSlashTmp": false
                },
                "reasoningEffort": "high"
            }
        }))
    }

    fn turn_started_ok(id: u64, turn_id: &str) -> Input {
        Input::Message(json!({
            "id": id,
            "result": {
                "turn": {
                    "id": turn_id,
                    "items": [],
                    "status": "inProgress",
                    "error": null
                }
            }
        }))
    }

    #[test]
    fn supports_validates_agent_args_modes_commands_and_mcp() {
        let mut turn = base_turn();
        assert!(supports(&turn));
        assert_eq!(config::EXPECTED_ARGS, &["app-server"]);

        turn.agent = "codex~work".to_owned();
        assert!(supports(&turn));

        turn.agent = "claude-code".to_owned();
        assert!(!supports(&turn));

        let mut bad_args = base_turn();
        bad_args.args = vec!["exec".to_owned()];
        assert!(!supports(&bad_args));

        let mut bad_mode = base_turn();
        bad_mode.mode = Some("plan".to_owned());
        assert!(!supports(&bad_mode));

        let mut slash = base_turn();
        slash.text = "/review uncommitted".to_owned();
        assert!(!supports(&slash));

        let mut sse_mcp = base_turn();
        sse_mcp.mcp_servers = vec![json!({
            "name": "legacy",
            "type": "sse",
            "url": "https://example.com/sse"
        })];
        assert!(!supports(&sse_mcp));

        let mut valid_mcp = base_turn();
        valid_mcp.mcp_servers = vec![json!({
            "name": "docs server",
            "type": "http",
            "url": "https://example.com/mcp",
            "headers": [{ "name": "X-Test", "value": "1" }]
        })];
        assert!(supports(&valid_mcp));

        let mut traversal = base_turn();
        traversal.cwd = PathBuf::from("/workspace/../etc");
        assert!(!supports(&traversal));
    }

    #[test]
    fn unsupported_command_is_rejected_without_sending_any_frame() {
        let mut turn = base_turn();
        turn.text = "/status".to_owned();
        let mut ch = ScriptedChannel::new(Vec::new());
        assert_eq!(run(&turn, &mut ch), Err("unsupported_command"));
        assert!(ch.sent.is_empty());
        assert!(ch.events.is_empty());
    }

    #[test]
    fn streams_session_reasoning_text_tools_usage_and_images_files() {
        let mut turn = base_turn();
        turn.images = vec![PathBuf::from("/workspace/repo/diagram.png")];
        turn.files = vec![PathBuf::from("/workspace/repo/src/main.rs")];

        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-42"),
            turn_started_ok(4, "turn-1"),
            Input::Message(json!({
                "method": "item/reasoning/summaryPartAdded",
                "params": { "threadId": "thr-42", "itemId": "r1" }
            })),
            Input::Message(json!({
                "method": "item/reasoning/summaryTextDelta",
                "params": { "threadId": "thr-42", "itemId": "r1", "summaryIndex": 0, "delta": "Inspecting main.rs" }
            })),
            Input::Message(json!({
                "method": "item/reasoning/textDelta",
                "params": { "threadId": "thr-42", "itemId": "r1", "contentIndex": 0, "delta": "hidden raw thought" }
            })),
            Input::Message(json!({
                "method": "item/started",
                "params": {
                    "threadId": "thr-42",
                    "item": {
                        "type": "commandExecution",
                        "id": "cmd-1",
                        "command": "/bin/zsh -lc 'cat src/main.rs'",
                        "cwd": "/workspace/repo",
                        "status": "inProgress",
                        "commandActions": [{ "type": "read", "command": "cat src/main.rs", "name": "main.rs", "path": "src/main.rs" }],
                        "aggregatedOutput": null,
                        "exitCode": null
                    }
                }
            })),
            Input::Message(json!({
                "method": "item/commandExecution/outputDelta",
                "params": { "threadId": "thr-42", "itemId": "cmd-1", "delta": "fn main() {}\n" }
            })),
            Input::Message(json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-42",
                    "item": {
                        "type": "commandExecution",
                        "id": "cmd-1",
                        "command": "/bin/zsh -lc 'cat src/main.rs'",
                        "cwd": "/workspace/repo",
                        "status": "completed",
                        "commandActions": [{ "type": "read", "command": "cat src/main.rs", "name": "main.rs", "path": "src/main.rs" }],
                        "aggregatedOutput": "fn main() {}\n",
                        "exitCode": 0
                    }
                }
            })),
            Input::Message(json!({
                "method": "item/agentMessage/delta",
                "params": { "threadId": "thr-42", "itemId": "m1", "delta": "Hello " }
            })),
            Input::Message(json!({
                "method": "item/agentMessage/delta",
                "params": { "threadId": "thr-42", "itemId": "m1", "delta": "world!" }
            })),
            // Completed item must not duplicate already-streamed deltas.
            Input::Message(json!({
                "method": "item/completed",
                "params": {
                    "threadId": "thr-42",
                    "item": { "type": "agentMessage", "id": "m1", "text": "Hello world!", "phase": "final_answer" }
                }
            })),
            Input::Message(json!({
                "method": "thread/tokenUsage/updated",
                "params": {
                    "threadId": "thr-42",
                    "tokenUsage": {
                        "total": {
                            "totalTokens": 1200,
                            "inputTokens": 1000,
                            "cachedInputTokens": 400,
                            "cacheWriteInputTokens": 100,
                            "outputTokens": 200,
                            "reasoningOutputTokens": 50
                        },
                        "last": {
                            "totalTokens": 1200,
                            "inputTokens": 1000,
                            "cachedInputTokens": 400,
                            "cacheWriteInputTokens": 100,
                            "outputTokens": 200,
                            "reasoningOutputTokens": 50
                        },
                        "modelContextWindow": 128000
                    }
                }
            })),
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-42",
                    "turn": { "id": "turn-1", "items": [], "status": "completed", "error": null }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Ok(Outcome::Completed));

        // Verify initialize -> initialized -> account/read -> thread/start -> turn/start.
        let methods: Vec<&str> = ch
            .sent
            .iter()
            .filter_map(|v| v.get("method").and_then(Value::as_str))
            .collect();
        assert_eq!(
            methods,
            vec![
                "initialize",
                "initialized",
                "account/read",
                "thread/start",
                "turn/start"
            ]
        );

        let turn_start = &ch.sent[4]["params"];
        assert_eq!(turn_start["threadId"], "thr-42");
        assert_eq!(turn_start["model"], "gpt-6-sol");
        assert_eq!(turn_start["effort"], "high");
        assert_eq!(turn_start["approvalPolicy"], "on-request");
        assert_eq!(turn_start["approvalsReviewer"], "user");
        assert_eq!(turn_start["sandboxPolicy"]["type"], "workspaceWrite");
        assert_eq!(turn_start["input"][0]["type"], "text");
        assert_eq!(turn_start["input"][1]["type"], "localImage");
        assert_eq!(
            turn_start["input"][1]["path"],
            "/workspace/repo/diagram.png"
        );
        assert_eq!(turn_start["input"][2]["type"], "mention");
        assert_eq!(turn_start["input"][2]["name"], "main.rs");

        // Verify emitted events.
        let session = ch.events.iter().find_map(|e| match e {
            Event::Session(id) => Some(id.as_str()),
            _ => None,
        });
        assert_eq!(session, Some("thr-42"));

        let text: String = ch
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Hello world!");

        let reasoning: String = ch
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Reasoning(r) => Some(r.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(reasoning, "Inspecting main.rs");

        let usage = ch.events.iter().find_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        });
        let usage = usage.expect("usage event");
        assert_eq!(usage["used"], 1200);
        assert_eq!(usage["size"], 128000);
        assert_eq!(usage["tokens"]["input"], 500);
        assert_eq!(usage["tokens"]["cacheRead"], 400);
        assert_eq!(usage["tokens"]["cacheWrite"], 100);
        assert_eq!(usage["tokens"]["output"], 200);
        assert_eq!(usage["tokens"]["thought"], 50);
    }

    #[test]
    fn enforces_auth_required_and_version_floor() {
        let turn = base_turn();

        // Version below 0.166.0 rejected before `initialized`.
        let mut old_ch = ScriptedChannel::new(vec![init_ok(1, "0.165.0")]);
        assert_eq!(run(&turn, &mut old_ch), Err("unsupported_version"));
        assert_eq!(old_ch.sent.len(), 1);

        // Missing OpenAI sign-in rejected before `thread/start`.
        let mut unauth_ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            Input::Message(json!({
                "id": 2,
                "result": {
                    "account": null,
                    "requiresOpenaiAuth": true
                }
            })),
        ]);
        assert_eq!(run(&turn, &mut unauth_ch), Err("auth_required"));
        let methods: Vec<&str> = unauth_ch
            .sent
            .iter()
            .filter_map(|v| v.get("method").and_then(Value::as_str))
            .collect();
        assert_eq!(methods, vec!["initialize", "initialized", "account/read"]);
    }

    #[test]
    fn custom_provider_must_be_confirmed_before_sending_a_prompt() {
        use crate::desktop::providers;

        let tmp = tempfile::tempdir().unwrap();
        let raw = json!({"agents":{"codex":{"enabled":true}}});
        let mut library = providers::State::default();
        let created = library
            .service(
                tmp.path(),
                &raw,
                &json!({
                    "action":"createProvider","name":"Local","authKind":"none",
                    "endpoints":{"responses":"http://127.0.0.1:8000/v1"},
                    "models":[{"id":"gpt-6-sol"}]
                }),
            )
            .unwrap();
        let id = created["providers"][0]["id"].as_str().unwrap();
        library
            .service(
                tmp.path(),
                &raw,
                &json!({"action":"bind","providerId":id,"agentId":"codex"}),
            )
            .unwrap();
        let encoded = format!("kettu-provider:{id}/gpt-6-sol");
        let expected = format!("kettu_{id}");
        let mut turn = base_turn();
        turn.provider = providers::resolve_launch(tmp.path(), "codex", Some(&encoded)).unwrap();
        for (method, resume, previous) in [
            ("thread/start", None, None),
            ("thread/resume", Some("original"), None),
            ("thread/fork", Some("original"), Some("previous")),
        ] {
            turn.resume = resume.map(str::to_owned);
            for result in [
                json!({"thread":{"id":"opened"},"modelProvider":"openai"}),
                json!({"thread":{"id":"opened","modelProvider":"kettu_other"}}),
                json!({"thread":{"id":"opened","modelProvider":"openai"},"modelProvider":expected}),
                json!({"thread":{"id":"opened"}}),
            ] {
                let mut ch = ScriptedChannel::new(vec![
                    init_ok(1, "0.177.1"),
                    Input::Message(json!({"id":2,"result":result})),
                ]);
                assert_eq!(run_after(&turn, &mut ch, previous), Err("invalid_response"));
                assert_eq!(ch.sent.len(), 3);
                assert_eq!(ch.sent[2]["method"], method);
                assert_eq!(ch.sent[2]["params"]["modelProvider"], expected);
                assert!(ch.events.is_empty());
            }
        }
        turn.resume = None;
        for result in [
            json!({"thread":{"id":"opened"},"modelProvider":expected}),
            json!({"thread":{"id":"opened","modelProvider":expected}}),
        ] {
            let mut ch = ScriptedChannel::new(vec![
                init_ok(1, "0.177.1"),
                Input::Message(json!({"id":2,"result":result})),
                turn_started_ok(3, "current"),
                Input::Message(json!({
                    "method":"turn/completed",
                    "params":{"threadId":"opened","turn":{"id":"current","status":"completed"}}
                })),
            ]);
            assert_eq!(run(&turn, &mut ch), Ok(Outcome::Completed));
            assert_eq!(ch.sent[3]["method"], "turn/start");
        }
    }

    #[test]
    fn turn_edits_fork_at_previous_turn_and_steer_only_the_live_turn() {
        let mut turn = base_turn();
        turn.resume = Some("original".into());
        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "forked"),
            turn_started_ok(4, "current"),
            Input::SteerMedia {
                text: "follow".into(),
                images: vec![PathBuf::from("/workspace/image.png")],
                files: vec![PathBuf::from("/workspace/message.txt")],
            },
            Input::Message(json!({"id":5,"result":{"turnId":"current"}})),
            Input::Message(json!({
                "method":"turn/completed",
                "params":{"threadId":"forked","turn":{"id":"current","status":"completed"}}
            })),
        ]);
        assert_eq!(
            run_after(&turn, &mut ch, Some("previous")),
            Ok(Outcome::Completed)
        );
        assert_eq!(ch.sent[3]["method"], "thread/fork");
        assert_eq!(ch.sent[3]["params"]["lastTurnId"], "previous");
        assert_eq!(ch.sent[5]["method"], "turn/steer");
        assert_eq!(ch.sent[5]["params"]["expectedTurnId"], "current");
        assert_eq!(ch.sent[5]["params"]["input"][0]["text"], "follow");
        assert_eq!(ch.sent[5]["params"]["input"][1]["type"], "localImage");
        assert_eq!(ch.sent[5]["params"]["input"][2]["name"], "message.txt");
        assert!(
            ch.events
                .iter()
                .any(|e| matches!(e, Event::TurnRef(id) if id == "current"))
        );
        assert!(
            ch.events
                .iter()
                .any(|e| matches!(e, Event::SteerResult(true)))
        );
    }

    #[test]
    fn resumes_existing_thread_and_preserves_follow_config_when_mode_omitted() {
        let mut turn = base_turn();
        turn.resume = Some("thr-existing".to_owned());
        turn.mode = None;

        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-existing"),
            turn_started_ok(4, "turn-2"),
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-existing",
                    "turn": { "id": "turn-2", "items": [], "status": "completed", "error": null }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Ok(Outcome::Completed));
        assert_eq!(ch.sent[3]["method"], "thread/resume");
        assert_eq!(ch.sent[3]["params"]["threadId"], "thr-existing");
        assert_eq!(ch.sent[3]["params"]["excludeTurns"], true);
        // Mode omitted -> never synthesize approvalPolicy or sandbox override.
        assert!(ch.sent[3]["params"].get("approvalPolicy").is_none());
        assert!(ch.sent[3]["params"].get("sandbox").is_none());
        assert!(ch.sent[4]["params"].get("approvalPolicy").is_none());
        assert!(ch.sent[4]["params"].get("sandboxPolicy").is_none());
    }

    #[test]
    fn surfaces_permissions_filters_unsafe_session_allow_and_never_auto_grants() {
        let mut turn = base_turn();
        turn.mode = Some("agent-full-access".to_owned());

        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-9"),
            turn_started_ok(4, "turn-9"),
            // Destructive command must NOT offer allow_for_session even if server proposes it.
            Input::Message(json!({
                "id": 99,
                "method": "item/commandExecution/requestApproval",
                "params": {
                    "threadId": "thr-9",
                    "turnId": "turn-9",
                    "itemId": "cmd-rm",
                    "command": "/bin/zsh -lc 'rm -rf build'",
                    "availableDecisions": ["accept", "acceptForSession", "decline", "cancel"]
                }
            })),
            Input::Choice {
                request: "99".to_owned(),
                option: "decline".to_owned(),
            },
            // Another thread's approval must be refused fail-closed without prompting the user.
            Input::Message(json!({
                "id": 100,
                "method": "item/fileChange/requestApproval",
                "params": {
                    "threadId": "thr-other",
                    "turnId": "turn-other",
                    "itemId": "fc-other"
                }
            })),
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-9",
                    "turn": { "id": "turn-9", "items": [], "status": "completed", "error": null }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Ok(Outcome::Completed));

        let perms: Vec<(&str, &Vec<Value>)> = ch
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Permission {
                    request, options, ..
                } => Some((request.as_str(), options)),
                _ => None,
            })
            .collect();
        assert_eq!(perms.len(), 1);
        assert_eq!(perms[0].0, "99");
        let option_ids: Vec<&str> = perms[0]
            .1
            .iter()
            .filter_map(|o| o.get("id").and_then(Value::as_str))
            .collect();
        // `allow_for_session` stripped for `rm -rf`; `cancel` ranked before `decline`.
        assert_eq!(option_ids, vec!["allow_once", "cancel", "decline"]);
        assert_eq!(perms[0].1[0]["kind"], "allow_once");
        assert_eq!(perms[0].1[1]["kind"], "reject_once");
        assert_eq!(perms[0].1[2]["kind"], "reject_once");

        // Verify JSON-RPC response to id 99 is decline, and id 100 (wrong thread) was refused.
        let resp_99 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(99)))
            .expect("response 99");
        assert_eq!(resp_99["result"]["decision"], "decline");

        let resp_100 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(100)))
            .expect("response 100");
        assert_eq!(resp_100["result"]["decision"], "decline");
    }

    #[test]
    fn cancel_declines_pending_approval_and_sends_turn_interrupt() {
        let turn = base_turn();
        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-c"),
            turn_started_ok(4, "turn-c"),
            Input::Message(json!({
                "id": "req-7",
                "method": "item/fileChange/requestApproval",
                "params": {
                    "threadId": "thr-c",
                    "turnId": "turn-c",
                    "itemId": "fc-1"
                }
            })),
            Input::Cancel,
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-c",
                    "turn": { "id": "turn-c", "items": [], "status": "interrupted", "error": null }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Ok(Outcome::Cancelled));

        let resp = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!("req-7")))
            .expect("approval cancel response");
        assert_eq!(resp["result"]["decision"], "cancel");

        let interrupt = ch
            .sent
            .iter()
            .find(|v| v.get("method") == Some(&json!("turn/interrupt")))
            .expect("turn/interrupt");
        assert_eq!(interrupt["params"]["threadId"], "thr-c");
        assert_eq!(interrupt["params"]["turnId"], "turn-c");
    }

    #[test]
    fn turn_failure_maps_unauthorized_and_never_retries_after_side_effects() {
        let turn = base_turn();
        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-f"),
            turn_started_ok(4, "turn-f"),
            Input::Message(json!({
                "method": "error",
                "params": {
                    "threadId": "thr-f",
                    "turnId": "turn-f",
                    "willRetry": false,
                    "error": {
                        "message": "401 Unauthorized",
                        "codexErrorInfo": "unauthorized",
                        "additionalDetails": null
                    }
                }
            })),
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-f",
                    "turn": {
                        "id": "turn-f",
                        "items": [],
                        "status": "failed",
                        "error": { "message": "retries exhausted", "codexErrorInfo": null, "additionalDetails": null }
                    }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Err("auth_required"));
        let turn_starts = ch
            .sent
            .iter()
            .filter(|v| v.get("method") == Some(&json!("turn/start")))
            .count();
        assert_eq!(turn_starts, 1);
    }

    #[test]
    fn handles_permissions_user_input_elicitations_and_unknown_requests() {
        let mut turn = base_turn();
        turn.mcp_servers = vec![json!({
            "name": "dyn_server",
            "type": "http",
            "url": "https://mcp.example.com"
        })];

        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-p"),
            turn_started_ok(4, "turn-p"),
            // 1. Additional permissions approval.
            Input::Message(json!({
                "id": 10,
                "method": "item/permissions/requestApproval",
                "params": {
                    "threadId": "thr-p",
                    "turnId": "turn-p",
                    "itemId": "perm-1",
                    "cwd": "/workspace/repo",
                    "reason": "Need network",
                    "permissions": { "network": { "enabled": true } }
                }
            })),
            Input::Choice {
                request: "10".to_owned(),
                option: "allow_permissions_turn".to_owned(),
            },
            // 2. User input question -> choose option 0.
            Input::Message(json!({
                "id": 11,
                "method": "item/tool/requestUserInput",
                "params": {
                    "threadId": "thr-p",
                    "turnId": "turn-p",
                    "itemId": "ask-1",
                    "questions": [{
                        "id": "q1",
                        "header": "Target",
                        "question": "Which target?",
                        "isOther": true,
                        "isSecret": false,
                        "options": [
                            { "label": "Debug", "description": "Fast build" },
                            { "label": "Release", "description": "Optimized" }
                        ]
                    }]
                }
            })),
            Input::Choice {
                request: "11".to_owned(),
                option: "answer:0".to_owned(),
            },
            // 3. Dynamic MCP server tool-call approval: allow_always must be suppressed, allow_session kept.
            Input::Message(json!({
                "id": 12,
                "method": "mcpServer/elicitation/request",
                "params": {
                    "threadId": "thr-p",
                    "turnId": "turn-p",
                    "serverName": "dyn_server",
                    "mode": "form",
                    "message": "Run lookup?",
                    "requestedSchema": { "type": "object", "properties": {} },
                    "_meta": {
                        "codex_approval_kind": "mcp_tool_call",
                        "tool_name": "search",
                        "persist": ["session", "always"]
                    }
                }
            })),
            Input::Choice {
                request: "12".to_owned(),
                option: "allow_session".to_owned(),
            },
            // 4. Non-web URL elicitation -> refused without prompting user.
            Input::Message(json!({
                "id": 13,
                "method": "mcpServer/elicitation/request",
                "params": {
                    "threadId": "thr-p",
                    "turnId": "turn-p",
                    "serverName": "dyn_server",
                    "mode": "url",
                    "elicitationId": "e1",
                    "message": "Open link",
                    "url": "javascript:alert(1)",
                    "_meta": null
                }
            })),
            // 5. Non-empty structured form -> refused fail-closed without prompting user.
            Input::Message(json!({
                "id": 14,
                "method": "mcpServer/elicitation/request",
                "params": {
                    "threadId": "thr-p",
                    "turnId": "turn-p",
                    "serverName": "dyn_server",
                    "mode": "form",
                    "message": "Enter token",
                    "requestedSchema": {
                        "type": "object",
                        "properties": { "token": { "type": "string" } }
                    },
                    "_meta": null
                }
            })),
            // 6. Unknown server request -> JSON-RPC -32601.
            Input::Message(json!({
                "id": 15,
                "method": "custom/unknownMethod",
                "params": { "threadId": "thr-p" }
            })),
            // 7. Pending request withdrawn by server via `serverRequest/resolved`.
            Input::Message(json!({
                "id": 16,
                "method": "item/fileChange/requestApproval",
                "params": { "threadId": "thr-p", "turnId": "turn-p", "itemId": "fc-w" }
            })),
            Input::Message(json!({
                "method": "serverRequest/resolved",
                "params": { "requestId": 16 }
            })),
            // Stale choice after withdrawal must not send a reply for id 16.
            Input::Choice {
                request: "16".to_owned(),
                option: "allow_once".to_owned(),
            },
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-p",
                    "turn": { "id": "turn-p", "items": [], "status": "completed", "error": null }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Ok(Outcome::Completed));

        let resp_10 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(10)))
            .unwrap();
        assert_eq!(resp_10["result"]["scope"], "turn");
        assert_eq!(resp_10["result"]["permissions"]["network"]["enabled"], true);

        let resp_11 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(11)))
            .unwrap();
        assert_eq!(resp_11["result"]["answers"]["q1"]["answers"][0], "Debug");

        let perm_12 = ch
            .events
            .iter()
            .find_map(|e| match e {
                Event::Permission {
                    request, options, ..
                } if request == "12" => Some(options),
                _ => None,
            })
            .expect("perm 12");
        let ids_12: Vec<&str> = perm_12
            .iter()
            .filter_map(|o| o.get("id").and_then(Value::as_str))
            .collect();
        assert!(ids_12.contains(&"allow_session"));
        assert!(!ids_12.contains(&"allow_always"));

        let resp_12 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(12)))
            .unwrap();
        assert_eq!(resp_12["result"]["action"], "accept");
        assert_eq!(resp_12["result"]["_meta"]["persist"], "session");

        let resp_13 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(13)))
            .unwrap();
        assert_eq!(resp_13["result"]["action"], "decline");

        let resp_14 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(14)))
            .unwrap();
        assert_eq!(resp_14["result"]["action"], "decline");

        let resp_15 = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(15)))
            .unwrap();
        assert_eq!(resp_15["error"]["code"], ERR_METHOD_NOT_FOUND);

        assert!(ch.sent.iter().all(|v| v.get("id") != Some(&json!(16))));
    }

    #[test]
    fn deferred_cancel_before_turn_start_response_sends_interrupt_once_turn_id_arrives() {
        let turn = base_turn();
        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-dc"),
            Input::Cancel,
            turn_started_ok(4, "turn-dc"),
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-dc",
                    "turn": { "id": "turn-dc", "items": [], "status": "interrupted", "error": null }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Ok(Outcome::Cancelled));
        let interrupts: Vec<&Value> = ch
            .sent
            .iter()
            .filter(|v| v.get("method") == Some(&json!("turn/interrupt")))
            .collect();
        assert_eq!(interrupts.len(), 1);
        assert_eq!(interrupts[0]["params"]["turnId"], "turn-dc");
    }

    fn quiet_turn(inputs: impl IntoIterator<Item = Input>) -> ScriptedChannel {
        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.180.0"),
            account_ok(2),
            thread_ok(3, "thread"),
            turn_started_ok(4, "turn"),
            Input::Timeout,
        ]);
        ch.inputs.extend(inputs);
        ch
    }

    fn thread_status(id: u64, thread: &str, status: &str) -> Input {
        Input::Message(json!({
            "id":id,"result":{"thread":{"id":thread,"status":{"type":status}}}
        }))
    }

    fn completed_turn() -> Input {
        Input::Message(json!({
            "method":"turn/completed",
            "params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}
        }))
    }

    #[test]
    fn quiet_active_turn_survives_multiple_idle_intervals_without_restarting() {
        let mut ch = quiet_turn([
            thread_status(5, "thread", "active"),
            Input::Timeout,
            thread_status(6, "thread", "active"),
            completed_turn(),
        ]);
        assert_eq!(run(&base_turn(), &mut ch), Ok(Outcome::Completed));
        assert_eq!(ch.sent.len(), 7);
        for request in &ch.sent[5..] {
            assert_eq!(request["method"], "thread/read");
            assert_eq!(
                request["params"],
                json!({"threadId":"thread","includeTurns":false})
            );
        }
        assert_eq!(
            ch.waits[4..],
            [
                TURN_IDLE_TIMEOUT,
                RPC_TIMEOUT,
                TURN_IDLE_TIMEOUT,
                RPC_TIMEOUT,
                TURN_IDLE_TIMEOUT
            ]
        );
    }

    #[test]
    fn quiet_turn_requires_a_matching_live_thread_or_a_real_completion() {
        for (inputs, error) in [
            (vec![Input::Timeout], "turn_timeout"),
            (vec![Input::Closed], "connection_closed"),
            (
                vec![Input::Message(
                    json!({"id":5,"error":{"code":ERR_AUTH_REQUIRED}}),
                )],
                "auth_required",
            ),
            (
                vec![thread_status(5, "other", "active")],
                "invalid_response",
            ),
            (
                vec![thread_status(5, "thread", "idle"), Input::Timeout],
                "turn_timeout",
            ),
            (
                vec![thread_status(9, "thread", "active"), Input::Timeout],
                "turn_timeout",
            ),
        ] {
            let mut ch = quiet_turn(inputs);
            assert_eq!(run(&base_turn(), &mut ch), Err(error));
            assert_eq!(ch.sent.len(), 6);
        }
        let mut ch = quiet_turn([thread_status(5, "thread", "idle"), completed_turn()]);
        assert_eq!(run(&base_turn(), &mut ch), Ok(Outcome::Completed));
        assert_eq!(ch.waits.last(), Some(&RPC_TIMEOUT));
    }

    #[test]
    fn fresh_output_supersedes_a_late_idle_check_while_steering() {
        let mut ch = quiet_turn([
            Input::Steer("follow".into()),
            Input::Message(json!({
                "method":"item/agentMessage/delta",
                "params":{"threadId":"thread","turnId":"turn","itemId":"msg","delta":"done"}
            })),
            thread_status(5, "thread", "idle"),
            Input::Message(json!({"id":6,"result":{"turnId":"turn"}})),
            completed_turn(),
        ]);
        assert_eq!(run(&base_turn(), &mut ch), Ok(Outcome::Completed));
        assert_eq!(ch.sent[6]["method"], "turn/steer");
        assert_eq!(ch.waits.last(), Some(&TURN_IDLE_TIMEOUT));
        assert!(
            ch.events
                .iter()
                .any(|e| matches!(e, Event::Text(s) if s == "done"))
        );
        assert!(
            ch.events
                .iter()
                .any(|e| matches!(e, Event::SteerResult(true)))
        );
    }

    #[test]
    fn idle_check_keeps_cancel_and_completion_responsive() {
        let mut ch = quiet_turn([completed_turn()]);
        assert_eq!(run(&base_turn(), &mut ch), Ok(Outcome::Completed));
        let mut ch = quiet_turn([
            Input::Cancel,
            thread_status(5, "thread", "idle"),
            Input::Timeout,
        ]);
        assert_eq!(run(&base_turn(), &mut ch), Ok(Outcome::Cancelled));
        assert_eq!(ch.sent[6]["method"], "turn/interrupt");
        assert_eq!(ch.waits.last(), Some(&CANCEL_DRAIN_TIMEOUT));
    }

    #[test]
    fn approval_timeout_refuses_fail_closed_and_returns_error() {
        let turn = base_turn();
        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            thread_ok(3, "thr-t"),
            turn_started_ok(4, "turn-t"),
            Input::Message(json!({
                "id": 77,
                "method": "item/commandExecution/requestApproval",
                "params": {
                    "threadId": "thr-t",
                    "turnId": "turn-t",
                    "itemId": "cmd-1",
                    "command": "git status"
                }
            })),
            Input::Timeout,
        ]);

        assert_eq!(run(&turn, &mut ch), Err("approval_timeout"));
        let resp = ch
            .sent
            .iter()
            .find(|v| v.get("id") == Some(&json!(77)))
            .expect("fail-closed response");
        assert_eq!(resp["result"]["decision"], "cancel");
    }

    #[test]
    fn resume_errors_map_to_static_codes() {
        let mut turn = base_turn();
        turn.resume = Some("thr-missing".to_owned());

        let cases = [
            (-32002, "No rollout found for thread", "session_not_found"),
            (
                -32001,
                "Thread already has an active writer lock",
                "session_busy",
            ),
            (
                -32001,
                "Cannot resume an archived thread",
                "session_archived",
            ),
        ];
        for (code, message, expected) in cases {
            let mut ch = ScriptedChannel::new(vec![
                init_ok(1, "0.177.1"),
                account_ok(2),
                Input::Message(json!({
                    "id": 3,
                    "error": { "code": code, "message": message }
                })),
            ]);
            assert_eq!(run(&turn, &mut ch), Err(expected));
        }
    }

    #[test]
    fn constrained_sandbox_reconciles_full_access_to_on_request() {
        let mut turn = base_turn();
        turn.mode = Some("agent-full-access".to_owned());

        let mut ch = ScriptedChannel::new(vec![
            init_ok(1, "0.177.1"),
            account_ok(2),
            Input::Message(json!({
                "id": 3,
                "result": {
                    "thread": { "id": "thr-con" },
                    "model": "gpt-6-sol",
                    "approvalPolicy": "never",
                    "approvalsReviewer": "user",
                    "sandbox": { "type": "workspaceWrite" }
                }
            })),
            turn_started_ok(4, "turn-con"),
            Input::Message(json!({
                "method": "turn/completed",
                "params": {
                    "threadId": "thr-con",
                    "turn": { "id": "turn-con", "items": [], "status": "completed", "error": null }
                }
            })),
        ]);

        assert_eq!(run(&turn, &mut ch), Ok(Outcome::Completed));
        assert_eq!(ch.sent[4]["method"], "turn/start");
        assert_eq!(ch.sent[4]["params"]["approvalPolicy"], "on-request");
    }
}
