use super::*;
use kettu_host_core::desktop::memory;

pub(super) fn schema(name: &str) -> Option<Value> {
    memory::schema(name)
}

pub(super) fn call(
    path: &Path,
    resume: &Resume,
    responses: &Sender<Event>,
    session: &str,
    name: &str,
    args: &serde_json::Map<String, Value>,
    direct_global: bool,
    generation: u64,
    local: &mut Local,
) -> ResultOf<Value> {
    if !resume.has_session(session) {
        return Err("operation_restricted");
    }
    if matches!(name, "list_memories" | "read_memory") {
        return memory::call(path, &resume.projects, session, name, args, false);
    }
    let (out, entry) =
        local
            .memories
            .write(path, &resume.projects, session, name, args, direct_global)?;
    local
        .turns
        .add_memory(generation, entry, resume, responses)?;
    Ok(out)
}
