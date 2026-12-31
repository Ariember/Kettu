//! Session-scoped memory details for local GPUI review links.
use super::*;
use crate::desktop::market::text::frontmatter_scalars;
use std::sync::atomic::{AtomicU64, Ordering};

fn scope(layer: &Layer<'_>) -> Value {
    match layer.project {
        Some(project) => json!({"layer":"project","project":project}),
        None => json!({"layer":"global"}),
    }
}

fn project_entry(entry: storage::Entry) -> Value {
    let fields = frontmatter_scalars(&entry.raw);
    let agent = fields
        .get("agent")
        .filter(|id| crate::desktop::agents::catalog::is_agent_id(id));
    json!({
        "id":entry.id,"title":entry.title,"description":entry.description,"body":entry.body,
        "createdAt":entry.created,"updatedAt":entry.updated,"sourceAgentId":agent,
        "sourceKind":if agent.is_some() { "agent" } else { "user" },"readOnly":true
    })
}

pub(in crate::desktop) fn card_target(
    profile: &Path,
    projects: &[(String, String)],
    session: &str,
    entry: &Value,
) -> ResultOf<Value> {
    let actor = caller(profile, projects, session)?;
    let layer = Layer::load(profile, &actor, entry["layer"].as_str().ok_or(INVALID)?)?;
    let id = entry["memoryId"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or(INVALID)?;
    layer.read(id)?.ok_or("not_found")?;
    let mut target = scope(&layer);
    target["entryId"] = json!(id);
    Ok(target)
}

pub fn service(
    profile: &Path,
    projects: &[(String, String)],
    session: &str,
    data: &Value,
    enabled: bool,
) -> ResultOf<Value> {
    static REVISION: AtomicU64 = AtomicU64::new(1);
    let _guard = crate::desktop::catalog::session_write_guard()?;
    let actor = caller(profile, projects, session)?;
    let fields = data.as_object().ok_or(INVALID)?;
    let mut result = match data["action"].as_str() {
        Some("get") if fields.len() == 3 => {
            let requested = &data["scope"];
            let layer = Layer::load(profile, &actor, requested["layer"].as_str().ok_or(INVALID)?)?;
            if requested != &scope(&layer) {
                return Err(DENIED);
            }
            let id = data["id"]
                .as_str()
                .filter(|id| valid_id(id))
                .ok_or(INVALID)?;
            let entry = layer.read(id)?.map(project_entry);
            json!({"action":"get","scope":requested,"entry":entry})
        }
        Some("overview") if fields.len() == 1 => {
            let global: Vec<_> = Layer::load(profile, &actor, "global")?
                .entries()?
                .into_iter()
                .map(project_entry)
                .collect();
            let mut visible = Vec::new();
            if let Some(path) = actor.project {
                let project = Layer::load(profile, &actor, "project")?;
                let count = project.entries()?.len();
                let name = Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path);
                visible.push(json!({"path":path,"name":name,"count":count}));
            }
            json!({"action":"overview","enabled":enabled,"globalCount":global.len(),
                "globalEntries":global,"projects":visible,"importable":0})
        }
        _ => return Err(INVALID),
    };
    result["revision"] = json!(REVISION.fetch_add(1, Ordering::Relaxed));
    Ok(result)
}
