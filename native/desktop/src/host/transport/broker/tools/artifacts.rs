use super::*;
use kettu_host_core::desktop::artifacts::mcp;

pub(super) fn schema(name: &str) -> Option<Value> {
    mcp::schema(name)
}

pub(super) fn call(
    path: &Path,
    resume: &Resume,
    responses: &Sender<Event>,
    session: &str,
    name: &str,
    args: &serde_json::Map<String, Value>,
) -> ResultOf<Value> {
    let (value, events) = mcp::call(
        path,
        &resume.projects,
        &resume.sessions,
        session,
        name,
        args,
    )?;
    services::notify(responses, "artifacts", events)?;
    Ok(value)
}
