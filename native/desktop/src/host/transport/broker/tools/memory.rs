use super::*;
use kettu_host_core::desktop::memory;

pub(super) fn schema(name: &str) -> Option<Value> {
    memory::schema(name)
}

pub(super) fn call(
    path: &Path,
    resume: &Resume,
    _responses: &Sender<Event>,
    session: &str,
    name: &str,
    args: &serde_json::Map<String, Value>,
    allow_write: bool,
) -> ResultOf<Value> {
    if !resume.has_session(session) {
        return Err("operation_restricted");
    }
    // The settings viewer owns its own revision stream when it opens the host.
    memory::call(path, &resume.projects, session, name, args, allow_write)
}
