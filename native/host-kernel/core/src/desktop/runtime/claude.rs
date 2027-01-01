//! The SDK owns the CLI and stdio. Only validated controls and projected events
//! cross the broker boundary, never SDK frames, environment values or stderr.

mod events;
#[cfg(test)]
mod tests;

use super::{DriverResult, Environment, Event, Input, Outcome, Turn, acp, pi, stdio};
use crate::desktop::agents::catalog::{harness_of, is_agent_id};
use claude_agent_sdk::{
    ClaudeClient, ClaudeOptions, ClaudeOptionsBuilder, ContentBlock, Effort, McpServerConfig,
    PermissionDecision, PermissionMode, SettingSource, ToolPermissionRequest,
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    process::Command,
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

type Emit<'a> = dyn FnMut(Event) -> DriverResult<()> + 'a;
type Approval = (ToolPermissionRequest, oneshot::Sender<PermissionDecision>);

fn permission(mode: Option<&str>) -> DriverResult<PermissionMode> {
    match mode.unwrap_or("default") {
        "default" => Ok(PermissionMode::Default),
        "plan" => Ok(PermissionMode::Plan),
        "acceptEdits" => Ok(PermissionMode::AcceptEdits),
        "auto" => Ok(PermissionMode::Auto),
        "bypassPermissions" => Ok(PermissionMode::BypassPermissions),
        "dontAsk" => Ok(PermissionMode::DontAsk),
        _ => Err("unsupported_mode"),
    }
}

pub(super) fn session_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

pub(crate) fn validate_selection(mode: Option<&str>, resume: Option<&str>) -> DriverResult<()> {
    permission(mode)?;
    // The CLI also accepts names. Only resume the exact persisted session.
    if resume.is_some_and(|id| !session_id(id)) {
        return Err("invalid_session_id");
    }
    Ok(())
}

pub(super) fn supports(turn: &Turn) -> bool {
    harness_of(&turn.agent) == "claude-code" && validate(turn).is_ok()
}

pub(super) fn validate(turn: &Turn) -> DriverResult<()> {
    if !is_agent_id(&turn.agent)
        || harness_of(&turn.agent) != "claude-code"
        || !turn.args.is_empty()
    {
        return Err("unsupported_agent");
    }
    validate_selection(turn.mode.as_deref(), turn.resume.as_deref())?;
    if turn.text.contains('\0')
        || turn.text.len() > 2 * 1024 * 1024
        || (turn.text.trim().is_empty() && turn.images.is_empty() && turn.files.is_empty())
    {
        return Err("invalid_prompt");
    }
    if turn.model.as_deref().is_some_and(|m| {
        m.is_empty()
            || m.len() > 512
            || m.starts_with('-')
            || m.starts_with("kettu-provider:")
            || m.chars().any(|c| c.is_control() || c.is_whitespace())
    }) {
        return Err("invalid_model");
    }
    if let Some(level) = &turn.effort {
        effort(level)?;
    }
    acp::checked_servers(&turn.mcp_servers)?;
    Ok(())
}

fn effort(level: &str) -> DriverResult<Effort> {
    serde_json::from_value(json!(level)).map_err(|_| "unsupported_effort")
}

pub(crate) fn options(program: &Path, cwd: &Path, env: &Environment) -> ClaudeOptionsBuilder {
    // Project MCP programs must pass the host's consent checks before launch.
    let mut options = ClaudeOptions::builder()
        .cli_path(program)
        .cwd(cwd)
        .setting_sources([SettingSource::User])
        .strict_mcp_config(true);
    for (name, value) in env {
        options = match value {
            Some(value) => options.env(name, value),
            None => options.env_remove(name),
        };
    }
    options
}

fn server_options(
    mut options: ClaudeOptionsBuilder,
    servers: &[Value],
) -> DriverResult<ClaudeOptionsBuilder> {
    fn pairs(entries: &Value) -> DriverResult<BTreeMap<String, String>> {
        let mut pairs = BTreeMap::new();
        for pair in entries.as_array().ok_or("invalid_mcp_server")? {
            let name = pair["name"].as_str().ok_or("invalid_mcp_server")?;
            let value = pair["value"].as_str().ok_or("invalid_mcp_server")?;
            if pairs.insert(name.to_owned(), value.to_owned()).is_some() {
                return Err("invalid_mcp_server");
            }
        }
        Ok(pairs)
    }
    for entry in acp::checked_servers(servers)? {
        let name = entry["name"].as_str().ok_or("invalid_mcp_server")?;
        let server = match entry["type"].as_str() {
            Some(kind @ ("http" | "sse")) => {
                let url = entry["url"]
                    .as_str()
                    .ok_or("invalid_mcp_server")?
                    .to_owned();
                let headers = pairs(&entry["headers"])?;
                if kind == "http" {
                    McpServerConfig::Http { url, headers }
                } else {
                    McpServerConfig::Sse { url, headers }
                }
            }
            _ => McpServerConfig::Stdio {
                command: entry["command"]
                    .as_str()
                    .ok_or("invalid_mcp_server")?
                    .to_owned(),
                args: serde_json::from_value(entry["args"].clone())
                    .map_err(|_| "invalid_mcp_server")?,
                env: pairs(&entry["env"])?,
            },
        };
        // File delivery is the SDK's private, lifetime-scoped configuration.
        options = options.external_mcp_server(name, server);
    }
    Ok(options)
}

fn prompt(turn: &Turn) -> DriverResult<Vec<ContentBlock>> {
    if turn.files.is_empty() && turn.images.is_empty() {
        return Ok(vec![ContentBlock::text(turn.text.clone())]);
    }
    let (message, images) = pi::prompt_with_media(turn)?;
    let mut blocks = Vec::new();
    if !message.is_empty() {
        blocks.push(ContentBlock::text(message));
    }
    for mut image in images {
        blocks.push(ContentBlock::Unknown(json!({
            "type":"image", "source":{"type":"base64","media_type":image["mimeType"],"data":image["data"].take()}
        })));
    }
    Ok(blocks)
}

fn sdk_error(err: claude_agent_sdk::Error) -> &'static str {
    use claude_agent_sdk::Error::*;
    match err {
        CliNotFound(_) | Spawn { .. } => "agent_unavailable",
        Timeout { .. } => "agent_timeout",
        InvalidOption(_) => "invalid_request",
        Protocol(_) | Json { .. } => "protocol_error",
        _ => "agent_failed",
    }
}

pub(super) fn drive(
    turn: &Turn,
    controls: Receiver<Input>,
    emit: &mut Emit<'_>,
) -> DriverResult<Outcome> {
    stdio::validate_turn(turn)?;
    drive_with(
        turn,
        controls,
        emit,
        options(&turn.program, &turn.cwd, &turn.environment),
    )
}

fn drive_with(
    turn: &Turn,
    controls: Receiver<Input>,
    emit: &mut Emit<'_>,
    builder: ClaudeOptionsBuilder,
) -> DriverResult<Outcome> {
    match controls.try_recv() {
        Ok(Input::Cancel | Input::Closed) | Err(TryRecvError::Disconnected) => {
            return Ok(Outcome::Cancelled);
        }
        Ok(Input::Steer(_) | Input::SteerMedia { .. }) => emit(Event::SteerResult(false))?,
        _ => {}
    }
    let mut builder = builder
        .permission_mode(permission(turn.mode.as_deref())?)
        .include_partial_messages(true)
        .wait_for_background_agents(true)
        .shutdown_timeout(Duration::from_secs(3));
    let mut cmd = Command::new(&turn.program);
    let _provider = turn
        .provider
        .as_ref()
        .map(|provider| provider.configure_process(&turn.agent, turn.model.as_deref(), &mut cmd))
        .transpose()?;
    for (key, value) in cmd.get_envs() {
        builder = match value {
            Some(value) => builder.env(key, value),
            None => builder.env_remove(key),
        };
    }
    if let Some(model) = &turn.model {
        builder = builder.model(model);
    }
    if let Some(level) = &turn.effort {
        builder = builder.effort(effort(level)?);
    }
    if let Some(id) = &turn.resume {
        builder = builder.resume(id);
    }
    let (send, receive) = mpsc::channel::<Approval>(32);
    let options = server_options(builder, &turn.mcp_servers)?
        .can_use_tool(move |request| {
            let send = send.clone();
            async move {
                let (tx, rx) = oneshot::channel();
                if send.send((request, tx)).await.is_ok()
                    && let Ok(answer) = rx.await
                {
                    return answer;
                }
                PermissionDecision::deny_and_interrupt("Approval channel closed")
            }
        })
        .build();
    let message = prompt(turn)?;
    tokio::runtime::Builder::new_current_thread().enable_all().build()
        .map_err(|_| "agent_unavailable")?.block_on(async {
            let connect = ClaudeClient::connect(options);
            tokio::pin!(connect);
            let mut tick = tokio::time::interval(Duration::from_millis(15));
            let client = loop {
                tokio::select! {
                    biased;
                    _ = tick.tick() => match controls.try_recv() {
                        Ok(Input::Cancel | Input::Closed) | Err(TryRecvError::Disconnected) => return Ok(Outcome::Cancelled),
                        Ok(Input::Steer(_) | Input::SteerMedia { .. }) => emit(Event::SteerResult(false))?,
                        _ => {}
                    },
                    result = &mut connect => break result.map_err(sdk_error)?,
                }
            };
            let result = run(&client, message, turn, receive, controls, emit).await;
            if !matches!(result, Ok(Outcome::Completed)) {
                // Interruption is best-effort. close still waits for exit or kills the child.
                let _ = tokio::time::timeout(Duration::from_millis(500), client.interrupt()).await;
            }
            let closed = client.close().await;
            match result {
                Ok(Outcome::Completed) => closed.map(|_| Outcome::Completed).map_err(sdk_error),
                other => other,
            }
        })
}

async fn run(
    client: &ClaudeClient,
    message: Vec<ContentBlock>,
    turn: &Turn,
    mut approvals: mpsc::Receiver<Approval>,
    controls: Receiver<Input>,
    emit: &mut Emit<'_>,
) -> DriverResult<Outcome> {
    client.send_message(message).await.map_err(sdk_error)?;
    let mut response = client.receive_response();
    let mut pending = HashMap::new();
    let mut sequence = 0u64;
    let mut output = events::Output::default();
    let mut tick = tokio::time::interval(Duration::from_millis(15));
    loop {
        tokio::select! {
            _ = tick.tick() => match controls.try_recv() {
                Ok(Input::Cancel | Input::Closed) | Err(TryRecvError::Disconnected) => return Ok(Outcome::Cancelled),
                Ok(Input::Choice { request, option }) => {
                    if let Some(reply) = pending.remove(&request) {
                        let choice = if option == "allow_once" {
                            PermissionDecision::allow()
                        } else {
                            PermissionDecision::deny("User denied this action")
                        };
                        let _ = oneshot::Sender::send(reply, choice);
                    }
                }
                // receive_response ends at the current turn. Leave follow-ups in the host queue.
                Ok(Input::SteerMedia {..} | Input::Steer(_)) => emit(Event::SteerResult(false))?,
                _ => {}
            },
            Some((req, tx)) = approvals.recv() => {
                if tx.is_closed() { continue; }
                sequence += 1;
                let request = format!("claude-{sequence}");
                emit(Event::Permission {
                    request:request.clone(),
                    title:events::safe(&req.tool_name),
                    detail:events::safe(&req.input.to_string()),
                    options:vec![
                        json!({"id":"allow_once","kind":"allow_once","name":"Allow once"}),
                        json!({"id":"reject_once","kind":"reject_once","name":"Deny"}),
                    ],
                })?;
                pending.insert(request, tx);
            }
            item = response.next() => {
                let Some(message) = item else { return output.finish(); };
                output.apply(message.map_err(sdk_error)?, turn.resume.as_deref(), emit)?;
            }
        }
    }
}
