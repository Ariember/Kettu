//! Interactive sessions may inspect the vault's redacted inventory, never its credentials.
use super::*;

pub(super) fn schema(name: &str) -> Option<Value> {
    (name == "ssh_list_servers").then(|| {
        json!({"type":"object","properties":{
        "group":{"type":"string","maxLength":64},
        "tier":{"type":"string","enum":["standard","production"]},
        "query":{"type":"string","maxLength":120}
    },"additionalProperties":false})
    })
}

pub(super) fn call(
    local: &mut Local,
    path: &Path,
    resume: &mut Resume,
    workspace: &mut Workspace,
    _responses: &Sender<Event>,
    session: &str,
    name: &str,
    args: &serde_json::Map<String, Value>,
) -> ResultOf<Value> {
    if name != "ssh_list_servers" {
        return Err("unsupported_op");
    }
    if !local.turns.owns(session) || !resume.has_session(session) {
        return Err("session_closed");
    }
    workspace.directory.tool_scope(session, resume)?;
    let catalog = catalog::catalog(path)?;
    if !catalog["sessions"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["id"] == session
                && row["origin"].is_null()
                && row["archivedAt"].is_null()
                && row["botId"].is_null()
        })
    }) {
        return Err("operation_restricted");
    }
    kettu_host_core::desktop::ssh::inventory::list_servers(path, args)
}
