//! General ACP stdio JSON-RPC protocol driver for Google Antigravity (`agy acp`)
//! and other ACP-compatible agents, aligned with `src/agent-host/acp`.
//!
//! Protocol-only: the caller owns subprocess spawning, environment, credentials, and
//! supervision through [`Channel`].

mod preflight;
mod protocol;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::{Channel, DriverResult, Event, Input, Outcome, Turn};
use preflight::{
    AGY_FULL_ACCESS_MODE, AGY_HELD_MODE, harness_of, has_agy_full_access_flag,
    has_any_control_chars, normalize_mcp_servers, validate_turn_preflight,
};
use protocol::{
    ERR_AUTH_REQUIRED, ERR_METHOD_NOT_FOUND, ERR_UNSUPPORTED_PROTOCOL_VERSION, IdleStop, InitInfo,
    MAX_ID_BYTES, SessionConfig, ToolSnapshot, build_prompt_blocks, classify_rpc_error,
    dual_initialize_params, echoes_v2_with_v1_fields, extract_prompt_response_usage,
    is_agy_session_load_fallback_error, map_goose_usage_notification, map_session_update,
    parse_auth_status_update, parse_init_info, parse_permission_request, parse_session_config,
    rpc_id_key, strict_v1_initialize_params, strict_v2_initialize_params,
    supported_protocol_versions,
};

const INIT_TIMEOUT: Duration = Duration::from_secs(30);
const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const TURN_TIMEOUT: Duration = Duration::from_secs(60);
const CANCEL_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGES_PER_TURN: usize = 65_536;
const MAX_CONCURRENT_PERMISSIONS: usize = 64;
const MAX_CANCEL_DRAIN_STEPS: usize = 128;

pub(super) fn checked_servers(servers: &[Value]) -> DriverResult<Vec<Value>> {
    normalize_mcp_servers(
        servers,
        1,
        preflight::McpSupport {
            stdio: true,
            http: true,
            sse: true,
        },
    )
}

#[derive(Clone, Debug)]
struct PendingPermission {
    rpc_id: Value,
    allowed_option_ids: Vec<String>,
}

struct RpcClient {
    next_id: u64,
    session_id: Option<String>,
    config: SessionConfig,
    tools: HashMap<String, ToolSnapshot>,
    messages_seen: usize,
    unauthenticated_reported: bool,
    v2_idle_stop: Option<IdleStop>,
}

impl RpcClient {
    fn new() -> Self {
        Self {
            next_id: 1,
            session_id: None,
            config: SessionConfig::default(),
            tools: HashMap::new(),
            messages_seen: 0,
            unauthenticated_reported: false,
            v2_idle_stop: None,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn count_message(&mut self) -> DriverResult<()> {
        self.messages_seen = self.messages_seen.saturating_add(1);
        if self.messages_seen > MAX_MESSAGES_PER_TURN {
            return Err("message_limit_exceeded");
        }
        Ok(())
    }

    fn send_request(
        &mut self,
        channel: &mut dyn Channel,
        method: &str,
        params: Value,
    ) -> DriverResult<u64> {
        let id = self.alloc_id();
        channel.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        Ok(id)
    }

    fn send_cancel_notification(
        &self,
        channel: &mut dyn Channel,
        session_id: &str,
    ) -> DriverResult<()> {
        channel.send(json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id },
        }))
    }

    /// Sends a JSON-RPC request and waits for its matching response during pre-prompt setup
    /// (initialize, session open/resume/load, config/mode/model mutations).
    fn call_setup(
        &mut self,
        channel: &mut dyn Channel,
        method: &str,
        params: Value,
        timeout: Duration,
        suppress_transcript: bool,
    ) -> DriverResult<SetupReply> {
        let req_id = self.send_request(channel, method, params)?;
        loop {
            match channel.recv(timeout)? {
                Input::Cancel => {
                    if let Some(sid) = self.session_id.clone() {
                        let _ = self.send_cancel_notification(channel, &sid);
                    }
                    return Ok(SetupReply::Cancelled);
                }
                Input::Closed => return Err("connection_closed"),
                Input::Timeout => return Err("timeout"),
                Input::Choice { .. } | Input::Steer(_) | Input::SteerMedia { .. } => {
                    // No interactive permission prompt is active during setup; ignore stale choice.
                }
                Input::Message(msg) => {
                    self.count_message()?;
                    if let Some(reply) = self.match_response(&msg, req_id) {
                        return Ok(reply);
                    }
                    self.handle_setup_incoming(channel, &msg, suppress_transcript)?;
                }
            }
        }
    }

    fn match_response(&self, msg: &Value, expected_id: u64) -> Option<SetupReply> {
        let obj = msg.as_object()?;
        if obj.contains_key("method") {
            return None;
        }
        let id_matches = obj.get("id").and_then(Value::as_u64) == Some(expected_id);
        if !id_matches {
            return None;
        }
        if let Some(error) = obj.get("error")
            && !error.is_null()
        {
            return Some(SetupReply::RpcError(error.clone()));
        }
        let result = obj.get("result").cloned().unwrap_or(Value::Null);
        Some(SetupReply::Result(result))
    }

    fn handle_setup_incoming(
        &mut self,
        channel: &mut dyn Channel,
        msg: &Value,
        suppress_transcript: bool,
    ) -> DriverResult<()> {
        let Some(obj) = msg.as_object() else {
            return Ok(());
        };
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return Ok(());
        };
        let has_id = obj.get("id").is_some_and(|v| !v.is_null());
        if has_id {
            let rpc_id = obj.get("id").cloned().unwrap_or(Value::Null);
            return reply_setup_request(channel, method, rpc_id);
        }
        match method {
            "session/update" => {
                if let Some(params) = obj.get("params").and_then(Value::as_object)
                    && self.matches_active_session(params.get("sessionId").and_then(Value::as_str))
                    && let Some(update) = params.get("update")
                {
                    let (events, _) = map_session_update(
                        update,
                        &mut self.config,
                        &mut self.tools,
                        suppress_transcript,
                    );
                    for ev in events {
                        channel.emit(ev)?;
                    }
                }
            }
            "auth/status_update" | "_auth/status_update" => {
                if let Some(params) = obj.get("params")
                    && let Some(unauth) = parse_auth_status_update(params)
                {
                    self.unauthenticated_reported = unauth;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn matches_active_session(&self, incoming: Option<&str>) -> bool {
        match (&self.session_id, incoming) {
            (Some(active), Some(sid)) => active == sid,
            (None, _) => true,
            (Some(_), None) => true,
        }
    }
}

enum SetupReply {
    Result(Value),
    RpcError(Value),
    Cancelled,
}

fn reply_setup_request(channel: &mut dyn Channel, method: &str, rpc_id: Value) -> DriverResult<()> {
    // Never auto-grant a permission request outside an active interactive prompt turn.
    if method == "session/request_permission" {
        return send_permission_cancelled(channel, rpc_id);
    }
    send_method_not_found(channel, rpc_id)
}

fn send_permission_selected(
    channel: &mut dyn Channel,
    rpc_id: Value,
    option_id: &str,
) -> DriverResult<()> {
    channel.send(json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "result": {
            "outcome": {
                "outcome": "selected",
                "optionId": option_id,
            }
        }
    }))
}

fn send_permission_cancelled(channel: &mut dyn Channel, rpc_id: Value) -> DriverResult<()> {
    channel.send(json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "result": {
            "outcome": {
                "outcome": "cancelled",
            }
        }
    }))
}

fn send_method_not_found(channel: &mut dyn Channel, rpc_id: Value) -> DriverResult<()> {
    channel.send(json!({
        "jsonrpc": "2.0",
        "id": rpc_id,
        "error": {
            "code": ERR_METHOD_NOT_FOUND,
            "message": "Method not found",
        }
    }))
}

/// Strict safe preflight: returns `true` only for recognized ACP-compatible agents with
/// expected ACP launch arguments and non-widening permission configuration.
pub(super) fn supports(turn: &Turn) -> bool {
    preflight::supports(turn)
}

pub(super) fn validate(turn: &Turn) -> DriverResult<()> {
    validate_turn_preflight(turn)
}

/// Executes one ACP turn over a caller-managed JSON-RPC [`Channel`].
pub(super) fn run(turn: &Turn, channel: &mut dyn Channel) -> DriverResult<Outcome> {
    validate_turn_preflight(turn)?;

    let mut client = RpcClient::new();

    // 1. Negotiate ACP v2/v1 via `initialize` (no side effects).
    let Some(init) = negotiate_initialize(&mut client, turn, channel)? else {
        return Ok(Outcome::Cancelled);
    };

    // 2. Validate MCP servers and prompt attachments strictly before opening/mutating a session.
    let mcp_servers = normalize_mcp_servers(&turn.mcp_servers, init.protocol_version, init.mcp)?;
    let prompt_blocks = build_prompt_blocks(turn, &init)?;

    // 3. Open or resume the session (suppressing historical replay during `session/load`).
    let Some(session_id) = open_or_resume_session(&mut client, turn, &init, mcp_servers, channel)?
    else {
        return Ok(Outcome::Cancelled);
    };
    client.session_id = Some(session_id.clone());

    if client.unauthenticated_reported {
        return Err("auth_required");
    }
    if harness_of(&turn.agent) == "deveco" && client.config.deveco_empty_models {
        return Err("auth_required");
    }

    channel.emit(Event::Session(session_id.clone()))?;

    // 4. Enforce requested permission mode, model, and effort strictly before `session/prompt`.
    if !apply_requested_mode(&mut client, turn, &init, &session_id, channel)? {
        return Ok(Outcome::Cancelled);
    }
    let mut model = turn.model.as_deref();
    let mut effort = turn.effort.as_deref();
    if turn.provider.is_some()
        && harness_of(&turn.agent) == "antigravity"
        && let (Some(requested), Some(opt)) = (model, client.config.model_option())
        && let Some((base, level)) = grouped_gateway_model(requested, |name| {
            opt.choices
                .iter()
                .any(|c| c.value == name || c.model_id.as_deref() == Some(name))
        })
    {
        if effort.is_some_and(|e| e != level) {
            return Err("unsupported_effort");
        }
        model = Some(base);
        effort = Some(level);
    }
    if !apply_requested_model(&mut client, turn, model, &session_id, channel)?
        || !apply_requested_effort(&mut client, effort, &session_id, channel)?
    {
        return Ok(Outcome::Cancelled);
    }
    if turn.provider.is_some() {
        if let (Some(opt), Some(model)) = (client.config.model_option(), model)
            && opt.current_value != model
            && !opt
                .choices
                .iter()
                .any(|c| c.value == opt.current_value && c.model_id.as_deref() == Some(model))
        {
            return Err("model_change_rejected");
        }
        if let Some(level) = effort
            && client
                .config
                .effort_option()
                .is_none_or(|o| o.current_value != level)
        {
            return Err("effort_change_rejected");
        }
    }

    // 5. Execute the prompt turn (no retries once `session/prompt` is sent).
    run_prompt_turn(
        &mut client,
        &init,
        &session_id,
        prompt_blocks,
        crate::desktop::board::live::is_acp_agy_agent(&turn.agent),
        channel,
    )
}

fn negotiate_initialize(
    client: &mut RpcClient,
    turn: &Turn,
    channel: &mut dyn Channel,
) -> DriverResult<Option<InitInfo>> {
    match client.call_setup(
        channel,
        "initialize",
        dual_initialize_params(),
        INIT_TIMEOUT,
        true,
    )? {
        SetupReply::Cancelled => return Ok(None),
        SetupReply::Result(res) if !echoes_v2_with_v1_fields(&res) => {
            return parse_init_info(&res, &turn.agent).map(Some);
        }
        SetupReply::Result(_) => {
            // Peer echoed v2 with v1 fields (e.g. Autohand 0.2.1); confirm strict v1.
        }
        SetupReply::RpcError(err) => {
            let code = err.get("code").and_then(Value::as_i64);
            if code == Some(ERR_AUTH_REQUIRED) || classify_rpc_error(&err) == "auth_required" {
                return Err("auth_required");
            }
            let supported = supported_protocol_versions(err.get("data"));
            if code == Some(ERR_UNSUPPORTED_PROTOCOL_VERSION)
                && supported.contains(&2)
                && !supported.contains(&1)
            {
                return match client.call_setup(
                    channel,
                    "initialize",
                    strict_v2_initialize_params(),
                    INIT_TIMEOUT,
                    true,
                )? {
                    SetupReply::Cancelled => Ok(None),
                    SetupReply::Result(res) => parse_init_info(&res, &turn.agent).map(Some),
                    SetupReply::RpcError(retry_err) => Err(classify_rpc_error(&retry_err)),
                };
            }
        }
    }

    match client.call_setup(
        channel,
        "initialize",
        strict_v1_initialize_params(),
        INIT_TIMEOUT,
        true,
    )? {
        SetupReply::Cancelled => Ok(None),
        SetupReply::Result(res) => parse_init_info(&res, &turn.agent).map(Some),
        SetupReply::RpcError(v1_err) => {
            let code = v1_err.get("code").and_then(Value::as_i64);
            let supported = supported_protocol_versions(v1_err.get("data"));
            if code == Some(ERR_UNSUPPORTED_PROTOCOL_VERSION) && supported.contains(&2) {
                return match client.call_setup(
                    channel,
                    "initialize",
                    strict_v2_initialize_params(),
                    INIT_TIMEOUT,
                    true,
                )? {
                    SetupReply::Cancelled => Ok(None),
                    SetupReply::Result(res) => parse_init_info(&res, &turn.agent).map(Some),
                    SetupReply::RpcError(v2_err) => Err(classify_rpc_error(&v2_err)),
                };
            }
            Err(classify_rpc_error(&v1_err))
        }
    }
}

fn open_or_resume_session(
    client: &mut RpcClient,
    turn: &Turn,
    init: &InitInfo,
    mcp_servers: Vec<Value>,
    channel: &mut dyn Channel,
) -> DriverResult<Option<String>> {
    let cwd = turn.cwd.to_str().ok_or("invalid_turn")?;

    if let Some(resume_id) = turn.resume.as_deref().map(str::trim) {
        if !init.resume_session && !init.load_session {
            return Err("resume_unsupported");
        }
        let params = json!({
            "sessionId": resume_id,
            "cwd": cwd,
            "mcpServers": mcp_servers,
        });

        let response = if init.resume_session {
            match client.call_setup(channel, "session/resume", params.clone(), RPC_TIMEOUT, true)? {
                SetupReply::Cancelled => return Ok(None),
                SetupReply::Result(res) => res,
                SetupReply::RpcError(err) => {
                    let code = err.get("code").and_then(Value::as_i64);
                    let can_fallback_load = init.load_session
                        && (code == Some(ERR_METHOD_NOT_FOUND)
                            || (harness_of(&turn.agent) == "antigravity"
                                && is_agy_session_load_fallback_error(&err)));
                    if can_fallback_load {
                        match client.call_setup(
                            channel,
                            "session/load",
                            params,
                            RPC_TIMEOUT,
                            true,
                        )? {
                            SetupReply::Cancelled => return Ok(None),
                            SetupReply::Result(res) => res,
                            SetupReply::RpcError(load_err) => {
                                return Err(classify_rpc_error(&load_err));
                            }
                        }
                    } else {
                        return Err(classify_rpc_error(&err));
                    }
                }
            }
        } else {
            match client.call_setup(channel, "session/load", params, RPC_TIMEOUT, true)? {
                SetupReply::Cancelled => return Ok(None),
                SetupReply::Result(res) => res,
                SetupReply::RpcError(err) => return Err(classify_rpc_error(&err)),
            }
        };

        let parsed = parse_session_config(&response);
        if !parsed.options.is_empty() || parsed.deveco_empty_models {
            client.config = parsed;
        }
        let returned_id = response
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_any_control_chars(s))
            .unwrap_or(resume_id);
        return Ok(Some(returned_id.to_string()));
    }

    let params = json!({
        "cwd": cwd,
        "mcpServers": mcp_servers,
    });
    let response = match client.call_setup(channel, "session/new", params, RPC_TIMEOUT, true)? {
        SetupReply::Cancelled => return Ok(None),
        SetupReply::Result(res) => res,
        SetupReply::RpcError(err) => return Err(classify_rpc_error(&err)),
    };

    let Some(session_id) = response
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= MAX_ID_BYTES && !has_any_control_chars(s))
    else {
        return Err("invalid_response");
    };
    let parsed = parse_session_config(&response);
    if !parsed.options.is_empty() || parsed.deveco_empty_models {
        client.config = parsed;
    }
    Ok(Some(session_id.to_string()))
}

fn apply_requested_mode(
    client: &mut RpcClient,
    turn: &Turn,
    init: &InitInfo,
    session_id: &str,
    channel: &mut dyn Channel,
) -> DriverResult<bool> {
    let Some(requested) = turn.mode.as_deref().map(str::trim) else {
        return Ok(true);
    };

    // For Antigravity full access (`--dangerously-skip-permissions` already verified in preflight),
    // the underlying ACP mode is held at `default` (`HELD_MODE`) per `agy-access.ts`.
    let target_mode = if harness_of(&turn.agent) == "antigravity"
        && requested == AGY_FULL_ACCESS_MODE
        && has_agy_full_access_flag(&turn.args)
    {
        AGY_HELD_MODE
    } else {
        requested
    };

    let Some(mode_opt) = client.config.mode_option().cloned() else {
        return Err("unsupported_mode");
    };

    if !mode_opt.choices.is_empty() && !mode_opt.choices.iter().any(|c| c.value == target_mode) {
        return Err("unsupported_mode");
    }

    if mode_opt.current_value == target_mode {
        return Ok(true);
    }

    if mode_opt.is_legacy_mode {
        if init.protocol_version == 2 {
            return Err("unsupported_mode");
        }
        match client.call_setup(
            channel,
            "session/set_mode",
            json!({
                "sessionId": session_id,
                "modeId": target_mode,
            }),
            RPC_TIMEOUT,
            true,
        )? {
            SetupReply::Cancelled => return Ok(false),
            SetupReply::Result(_) => {
                client.config.set_mode_value(target_mode);
                return Ok(true);
            }
            SetupReply::RpcError(err) => {
                if err.get("code").and_then(Value::as_i64) == Some(ERR_METHOD_NOT_FOUND) {
                    return Err("unsupported_mode");
                }
                return Err(classify_rpc_error(&err));
            }
        }
    }

    let response = match client.call_setup(
        channel,
        "session/set_config_option",
        json!({
            "sessionId": session_id,
            "configId": mode_opt.id,
            "value": target_mode,
        }),
        RPC_TIMEOUT,
        true,
    )? {
        SetupReply::Cancelled => return Ok(false),
        SetupReply::Result(res) => res,
        SetupReply::RpcError(err) => {
            if err.get("code").and_then(Value::as_i64) == Some(ERR_METHOD_NOT_FOUND) {
                return Err("unsupported_mode");
            }
            return Err(classify_rpc_error(&err));
        }
    };

    if let Some(items) = response.get("configOptions").and_then(Value::as_array) {
        client.config.merge_from_array(items);
        if let Some(updated) = client.config.mode_option()
            && !updated.current_value.is_empty()
            && updated.current_value != target_mode
        {
            return Err("mode_change_rejected");
        }
    } else {
        client.config.set_mode_value(target_mode);
    }

    Ok(true)
}

// Some gateway versions expose a suffixed model as a base model and a
// separate thought_level. Never strip a suffix from an exact offered ID.
fn grouped_gateway_model(model: &str, offers: impl Fn(&str) -> bool) -> Option<(&str, &str)> {
    let (base, level) = model.rsplit_once('-')?;
    if base.is_empty()
        || offers(model)
        || !offers(base)
        || !matches!(
            level,
            "none" | "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
        )
    {
        return None;
    }
    Some((base, level))
}

fn apply_requested_model(
    client: &mut RpcClient,
    turn: &Turn,
    model: Option<&str>,
    session_id: &str,
    channel: &mut dyn Channel,
) -> DriverResult<bool> {
    let Some(requested) = model.map(str::trim) else {
        return Ok(true);
    };

    let model_opt = client.config.model_option().cloned();
    if turn.provider.is_some() && model_opt.is_none() {
        // These adapters take their model only from the process configuration.
        return match harness_of(&turn.agent) {
            "poolside" | "dirac" | "sigit" | "glm" | "deepagents" | "gemini" | "goose"
            | "codewhale" | "fast-agent" => Ok(true),
            _ => Err("provider_unavailable"),
        };
    }
    let target_value = if let Some(ref opt) = model_opt {
        if !opt.choices.is_empty() {
            let matched = opt
                .choices
                .iter()
                .find(|c| c.value == requested || c.model_id.as_deref() == Some(requested));
            let Some(choice) = matched else {
                return Err("unsupported_model");
            };
            choice.value.clone()
        } else {
            requested.to_string()
        }
    } else {
        requested.to_string()
    };

    if let Some(ref opt) = model_opt
        && opt.current_value == target_value
    {
        return Ok(true);
    }

    let use_legacy_only = model_opt.as_ref().is_none_or(|opt| opt.is_legacy_model);
    if !use_legacy_only && let Some(ref opt) = model_opt {
        match client.call_setup(
            channel,
            "session/set_config_option",
            json!({
                "sessionId": session_id,
                "configId": opt.id,
                "value": target_value,
            }),
            RPC_TIMEOUT,
            true,
        )? {
            SetupReply::Cancelled => return Ok(false),
            SetupReply::Result(res) => {
                if let Some(items) = res.get("configOptions").and_then(Value::as_array) {
                    client.config.merge_from_array(items);
                }
                return Ok(true);
            }
            SetupReply::RpcError(err) => {
                if err.get("code").and_then(Value::as_i64) != Some(ERR_METHOD_NOT_FOUND) {
                    return Err(classify_rpc_error(&err));
                }
                // Fall back to legacy `session/set_model` on `-32601`.
            }
        }
    }

    match client.call_setup(
        channel,
        "session/set_model",
        json!({
            "sessionId": session_id,
            "modelId": target_value,
        }),
        RPC_TIMEOUT,
        true,
    )? {
        SetupReply::Cancelled => Ok(false),
        SetupReply::Result(res) => {
            if let Some(items) = res.get("configOptions").and_then(Value::as_array) {
                client.config.merge_from_array(items);
            }
            Ok(true)
        }
        SetupReply::RpcError(err) => {
            if err.get("code").and_then(Value::as_i64) == Some(ERR_METHOD_NOT_FOUND) {
                return Err("unsupported_model");
            }
            Err(classify_rpc_error(&err))
        }
    }
}

fn apply_requested_effort(
    client: &mut RpcClient,
    effort: Option<&str>,
    session_id: &str,
    channel: &mut dyn Channel,
) -> DriverResult<bool> {
    let Some(requested) = effort.map(str::trim) else {
        return Ok(true);
    };

    let Some(effort_opt) = client.config.effort_option().cloned() else {
        return Err("unsupported_effort");
    };

    if !effort_opt.choices.is_empty() && !effort_opt.choices.iter().any(|c| c.value == requested) {
        return Err("unsupported_effort");
    }

    if effort_opt.current_value == requested {
        return Ok(true);
    }

    match client.call_setup(
        channel,
        "session/set_config_option",
        json!({
            "sessionId": session_id,
            "configId": effort_opt.id,
            "value": requested,
        }),
        RPC_TIMEOUT,
        true,
    )? {
        SetupReply::Cancelled => Ok(false),
        SetupReply::Result(res) => {
            if let Some(items) = res.get("configOptions").and_then(Value::as_array) {
                client.config.merge_from_array(items);
            }
            Ok(true)
        }
        SetupReply::RpcError(err) => {
            if err.get("code").and_then(Value::as_i64) == Some(ERR_METHOD_NOT_FOUND) {
                return Err("unsupported_effort");
            }
            Err(classify_rpc_error(&err))
        }
    }
}

fn next_idempotency_key() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("oinas-{}-{nanos}-{seq}", std::process::id())
}

fn run_prompt_turn(
    client: &mut RpcClient,
    init: &InitInfo,
    session_id: &str,
    prompt_blocks: Vec<Value>,
    observe_board: bool,
    channel: &mut dyn Channel,
) -> DriverResult<Outcome> {
    let prompt_params = if init.protocol_version == 2 {
        json!({
            "sessionId": session_id,
            "prompt": prompt_blocks,
            "idempotencyKey": next_idempotency_key(),
        })
    } else {
        json!({
            "sessionId": session_id,
            "prompt": prompt_blocks,
        })
    };
    let prompt_req_id = client.send_request(channel, "session/prompt", prompt_params)?;

    let mut pending_permissions: HashMap<String, PendingPermission> = HashMap::new();
    let mut perm_seq: u64 = 1;
    let mut cancelling = false;
    let mut cancel_drain_steps: usize = 0;
    let mut v2_prompt_accepted = false;

    loop {
        let timeout = if cancelling {
            CANCEL_DRAIN_TIMEOUT
        } else {
            TURN_TIMEOUT
        };

        match channel.recv(timeout)? {
            Input::Cancel => {
                if !cancelling {
                    cancelling = true;
                    cancel_all_permissions(&mut pending_permissions, channel)?;
                    let _ = client.send_cancel_notification(channel, session_id);
                }
            }
            Input::Timeout => {
                cancel_all_permissions(&mut pending_permissions, channel)?;
                if cancelling {
                    return Ok(Outcome::Cancelled);
                }
                return Err("timeout");
            }
            Input::Closed => {
                if cancelling {
                    return Ok(Outcome::Cancelled);
                }
                return Err("connection_closed");
            }
            Input::Steer(_) | Input::SteerMedia { .. } => return Err("operation_restricted"),
            Input::Choice { request, option } => {
                if cancelling {
                    continue;
                }
                let Some(pending) = pending_permissions.remove(&request) else {
                    // Ignore unknown/stale permission choice; never fabricate an approval.
                    continue;
                };
                if pending.allowed_option_ids.iter().any(|id| id == &option) {
                    send_permission_selected(channel, pending.rpc_id, &option)?;
                } else if option == "cancelled" {
                    send_permission_cancelled(channel, pending.rpc_id)?;
                } else {
                    let _ = send_permission_cancelled(channel, pending.rpc_id);
                    cancel_all_permissions(&mut pending_permissions, channel)?;
                    return Err("invalid_permission_choice");
                }
            }
            Input::Message(msg) => {
                client.count_message()?;
                if cancelling {
                    cancel_drain_steps = cancel_drain_steps.saturating_add(1);
                    if cancel_drain_steps > MAX_CANCEL_DRAIN_STEPS {
                        return Ok(Outcome::Cancelled);
                    }
                }

                // 1. Check if this is the JSON-RPC response to `session/prompt`.
                if !v2_prompt_accepted
                    && let Some(reply) = client.match_response(&msg, prompt_req_id)
                {
                    cancel_all_permissions(&mut pending_permissions, channel)?;
                    match reply {
                        SetupReply::Cancelled => return Ok(Outcome::Cancelled),
                        SetupReply::RpcError(err) => {
                            let code = classify_rpc_error(&err);
                            if cancelling && code == "request_cancelled" {
                                return Ok(Outcome::Cancelled);
                            }
                            return Err(code);
                        }
                        SetupReply::Result(res) => {
                            if let Some(usage) = extract_prompt_response_usage(&res) {
                                channel.emit(Event::Usage(usage))?;
                            }
                            if let Some(stop) = res.get("stopReason").and_then(Value::as_str) {
                                return match stop {
                                    "cancelled" => Ok(Outcome::Cancelled),
                                    "end_turn" | "max_tokens" | "max_turn_requests" | "refusal" => {
                                        if cancelling {
                                            Ok(Outcome::Cancelled)
                                        } else {
                                            Ok(Outcome::Completed)
                                        }
                                    }
                                    "error" => Err("agent_error"),
                                    _ => Err("invalid_response"),
                                };
                            }
                            // ACP v2 returns `{ messageId }` immediately; wait for `state_update` idle.
                            if init.protocol_version == 2
                                && res.get("messageId").and_then(Value::as_str).is_some()
                            {
                                v2_prompt_accepted = true;
                                if let Some(idle) = client.v2_idle_stop.take() {
                                    return finish_v2_idle(idle, cancelling);
                                }
                                continue;
                            }
                            return Err("invalid_response");
                        }
                    }
                }

                // 2. Process incoming notification or server-to-client request.
                let Some(obj) = msg.as_object() else {
                    continue;
                };
                let Some(method) = obj.get("method").and_then(Value::as_str) else {
                    continue;
                };
                let rpc_id = obj.get("id").filter(|v| !v.is_null()).cloned();

                match method {
                    "session/update" => {
                        if let Some(params) = obj.get("params").and_then(Value::as_object)
                            && client.matches_active_session(
                                params.get("sessionId").and_then(Value::as_str),
                            )
                            && let Some(update) = params.get("update")
                        {
                            if observe_board
                                && matches!(
                                    update["sessionUpdate"].as_str(),
                                    Some(
                                        "session_message"
                                            | "session_message_chunk"
                                            | "tool_call"
                                            | "tool_call_update"
                                    )
                                )
                            {
                                channel.emit(Event::BoardUpdate(update.clone()))?;
                            }
                            let (events, idle) = map_session_update(
                                update,
                                &mut client.config,
                                &mut client.tools,
                                false,
                            );
                            for ev in events {
                                channel.emit(ev)?;
                            }
                            if let Some(idle_stop) = idle {
                                if matches!(idle_stop, IdleStop::Running) {
                                    client.v2_idle_stop = None;
                                } else if v2_prompt_accepted {
                                    cancel_all_permissions(&mut pending_permissions, channel)?;
                                    return finish_v2_idle(idle_stop, cancelling);
                                } else {
                                    client.v2_idle_stop = Some(idle_stop);
                                }
                            }
                        }
                    }
                    "_goose/unstable/session/update" => {
                        if let Some(params) = obj.get("params")
                            && let Some(ev) = map_goose_usage_notification(params)
                        {
                            channel.emit(ev)?;
                        }
                    }
                    "session/request_permission" => {
                        let Some(id_val) = rpc_id else {
                            continue;
                        };
                        if cancelling || pending_permissions.len() >= MAX_CONCURRENT_PERMISSIONS {
                            send_permission_cancelled(channel, id_val)?;
                            continue;
                        }
                        let Some(params) = obj.get("params") else {
                            send_permission_cancelled(channel, id_val)?;
                            continue;
                        };
                        let Some(parsed) = parse_permission_request(params, &mut client.tools)
                        else {
                            send_permission_cancelled(channel, id_val)?;
                            continue;
                        };
                        if let Some(ref perm_sid) = parsed.session_id
                            && perm_sid != session_id
                        {
                            // Never approve a permission request belonging to another session.
                            send_permission_cancelled(channel, id_val)?;
                            continue;
                        }
                        let request_key = match rpc_id_key(&id_val) {
                            Some(key) if !pending_permissions.contains_key(&key) => key,
                            _ => {
                                let key = format!("perm-{perm_seq}");
                                perm_seq = perm_seq.saturating_add(1);
                                key
                            }
                        };
                        if let Some(tool_ev) = parsed.tool_event {
                            channel.emit(tool_ev)?;
                        }
                        pending_permissions.insert(
                            request_key.clone(),
                            PendingPermission {
                                rpc_id: id_val,
                                allowed_option_ids: parsed.allowed_option_ids,
                            },
                        );
                        channel.emit(Event::Permission {
                            request: request_key,
                            title: parsed.title,
                            detail: parsed.detail,
                            options: parsed.options,
                        })?;
                    }
                    "auth/status_update" | "_auth/status_update" => {
                        if let Some(params) = obj.get("params")
                            && let Some(unauth) = parse_auth_status_update(params)
                        {
                            client.unauthenticated_reported = unauth;
                        }
                    }
                    _ => {
                        if let Some(id_val) = rpc_id {
                            send_method_not_found(channel, id_val)?;
                        }
                    }
                }
            }
        }
    }
}

fn finish_v2_idle(idle: IdleStop, cancelling: bool) -> DriverResult<Outcome> {
    match idle {
        IdleStop::Running => Err("invalid_response"),
        IdleStop::Completed => {
            if cancelling {
                Ok(Outcome::Cancelled)
            } else {
                Ok(Outcome::Completed)
            }
        }
        IdleStop::Cancelled => Ok(Outcome::Cancelled),
        IdleStop::AuthRequired => Err("auth_required"),
        IdleStop::Error => Err("agent_error"),
        IdleStop::Invalid => Err("invalid_response"),
    }
}

fn cancel_all_permissions(
    pending: &mut HashMap<String, PendingPermission>,
    channel: &mut dyn Channel,
) -> DriverResult<()> {
    let entries: Vec<PendingPermission> = pending.drain().map(|(_, p)| p).collect();
    for item in entries {
        let _ = send_permission_cancelled(channel, item.rpc_id);
    }
    Ok(())
}
