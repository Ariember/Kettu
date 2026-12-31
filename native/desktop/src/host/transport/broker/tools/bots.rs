//! Direct user sessions may inspect public local Bot identities, never work ledgers.
use super::*;

pub(super) fn schema(name: &str) -> Option<Value> {
    let (fields, required) = match name {
        "list_bots" => (
            json!({"host":{"type":"string","enum":["local","self","this"]}}),
            vec![],
        ),
        "get_bot" => (
            json!({"bot":{"type":"string","minLength":1,"maxLength":64},
            "includeRole":{"type":"boolean","enum":[false]}}),
            vec!["bot"],
        ),
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":fields,"required":required,"additionalProperties":false}),
    )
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
    let args = checked_args(name, args)?;
    if !local.turns.owns(session) || !resume.has_session(session) {
        return Err("session_closed");
    }
    workspace.directory.tool_scope(session, resume)?;
    let reference = match name {
        "list_bots" => None,
        "get_bot" => Some(args["bot"].as_str().ok_or("invalid_request")?),
        _ => return Err("operation_restricted"),
    };
    kettu_host_core::desktop::bots::tool_summary(path, session, reference)
}
