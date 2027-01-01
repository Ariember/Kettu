//! Native desktop `settings` actions for agent profiles, models, details,
//! gateway catalogs, and user slash commands.
//!
//! Handles `agentPage`, `agentDetails`, `agentLightModels`, `agentCommands`,
//! and `agentShowCommand` purely from local profile state, caches, and
//! filesystem metadata without executing external agent CLIs or network calls.

mod commands;
mod details;
mod gateway;
mod models;
mod state;

#[cfg(test)]
mod tests;

use std::path::Path;

use serde_json::{Map, Value};

pub(super) fn handles(action: &str) -> bool {
    matches!(
        action,
        "agentPage" | "agentDetails" | "agentLightModels" | "agentCommands" | "agentShowCommand"
    )
}

pub(super) fn service(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Value,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let obj = data.as_object().ok_or("invalid_request")?;
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;

    match action {
        "agentCommands" | "agentShowCommand" => commands::handle(profile, raw, action, obj),
        "agentDetails" => details::handle_agent_details(profile, raw, obj),
        "agentLightModels" => models::handle_light_models(profile, raw, obj),
        "agentPage" => handle_agent_page(profile, raw, snapshot, obj),
        _ => Err("unsupported_op"),
    }
}

fn handle_agent_page(
    profile: &Path,
    raw: &Value,
    snapshot: &Value,
    data: &Map<String, Value>,
) -> Result<(Value, Option<(Value, Value)>), &'static str> {
    let op = data.get("op").and_then(Value::as_str);
    if op == Some("roleModels") {
        return models::handle_role_models(profile, raw, snapshot, data);
    }

    let agent_id = state::validate_agent_id(data.get("agentId"))?;
    let op = op.ok_or("invalid_request")?;

    match op {
        "verifyAccount" => models::handle_verify_account(profile, raw, agent_id, data),
        "dsh" => details::handle_dsh_diagnostics(profile, raw, snapshot, agent_id, data),
        "gateway" | "readGateway" | "refreshGateway" => {
            gateway::handle_read_gateway(profile, agent_id, op, data)
        }
        "gatewayTicks" => gateway::handle_gateway_ticks(profile, agent_id, data),
        "gatewayPolicy" => gateway::handle_gateway_policy(profile, agent_id, data),
        "unpin" | "reorder" => models::handle_pin_mutation(profile, raw, agent_id, op, data),
        "models" | "refreshModels" | "firstModels" => {
            models::handle_agent_models(profile, raw, agent_id, op, data)
        }
        _ => {
            state::check_allowed_fields(data, &["action", "agentId", "op"])?;
            Err("invalid_request")
        }
    }
}
