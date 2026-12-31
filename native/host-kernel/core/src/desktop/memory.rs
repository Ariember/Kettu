//! Builtin memory tools for a live, locally owned interactive session.
//! Match src/agent-host/memory/{tools,builtin-driver,entry-file}.ts.
pub mod read;
mod storage;
mod writes;
pub use writes::Journal;
#[cfg(test)]
mod tests;

use super::account::store;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

type ResultOf<T> = Result<T, &'static str>;
const INVALID: &str = "invalid_request";
const DENIED: &str = "operation_restricted";
const FAILED: &str = "request_failed";
const PAGE: usize = 100;
const LIMIT: usize = 300;
const TITLE: usize = 80;
const DESCRIPTION: usize = 200;
const BODY: usize = 8_000;

pub fn schema(name: &str) -> Option<Value> {
    let layer = json!({"type":"string","enum":["project","global"]});
    let id = json!({"type":"string","pattern":"^[a-z0-9][a-z0-9-]{0,63}$","maxLength":64});
    let (properties, required) = match name {
        "list_memories" => (
            json!({"layer":layer,"query":{"type":"string","maxLength":200},"offset":{"type":"integer","minimum":0}}),
            vec![],
        ),
        "read_memory" | "forget_memory" => (json!({"layer":layer,"id":id}), vec!["layer", "id"]),
        "remember" | "update_memory" => {
            let mut fields = json!({"layer":layer,"title":{"type":"string","minLength":1,"maxLength":TITLE},
                "description":{"type":"string","maxLength":DESCRIPTION},"body":{"type":"string","maxLength":BODY}});
            if name == "remember" {
                fields["layer"]["default"] = json!("project");
                (fields, vec!["title", "description", "body"])
            } else {
                fields["id"] = id;
                (fields, vec!["layer", "id"])
            }
        }
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
    )
}

fn folded(value: &str) -> String {
    value
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}

fn valid_id(id: &str) -> bool {
    id != "memory"
        && (1..=64).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !matches!(id, "con" | "aux" | "nul" | "prn")
        && !(id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}

fn value<'a>(args: &'a Map<String, Value>, key: &str) -> ResultOf<Option<&'a str>> {
    args.get(key)
        .map(|v| v.as_str().filter(|s| !s.contains('\0')).ok_or(INVALID))
        .transpose()
}

struct Caller<'a> {
    project: Option<&'a str>,
    agent: String,
    session: &'a str,
}

fn caller<'a>(
    profile: &Path,
    projects: &'a [(String, String)],
    session: &'a str,
) -> ResultOf<Caller<'a>> {
    store::check_profile_dir(profile)?;
    let state = profile.join("state");
    if !store::check_dir_or_missing(&state).map_err(|_| DENIED)? {
        return Err(DENIED);
    }
    for name in [
        "project-move",
        "project-move-request.json",
        "sessions-unreadable.json",
    ] {
        if state.join(name).try_exists().map_err(|_| FAILED)? {
            return Err(DENIED);
        }
    }
    let bytes = store::read_checked_file(&state.join("sessions.json"), 32 * 1024 * 1024)
        .map_err(|_| FAILED)?
        .ok_or(DENIED)?;
    let index: Value = serde_json::from_slice(&bytes).map_err(|_| FAILED)?;
    let mut matches = index["sessions"]
        .as_array()
        .ok_or(DENIED)?
        .iter()
        .filter(|row| row["id"] == session);
    let row = matches.next().ok_or(DENIED)?;
    if matches.next().is_some()
        || row["origin"] != "user"
        || row["prepared"] == true
        || ["archivedAt", "bot", "task", "routine"]
            .iter()
            .any(|k| !row[*k].is_null())
    {
        return Err(DENIED);
    }
    let agent = row["agentId"]
        .as_str()
        .filter(|s| super::agents::catalog::is_agent_id(s))
        .ok_or(DENIED)?
        .to_owned();
    let project = if row["scratch"] == true {
        None
    } else {
        let path = row["projectPath"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or(DENIED)?;
        if row["projectOwner"]
            .as_str()
            .is_some_and(|owner| owner != path)
        {
            return Err(DENIED);
        }
        Some(
            projects
                .iter()
                .find(|(p, _)| p == path)
                .ok_or(DENIED)?
                .0
                .as_str(),
        )
    };
    Ok(Caller {
        project,
        agent,
        session,
    })
}

struct Layer<'a> {
    name: &'static str,
    project: Option<&'a str>,
    dir: PathBuf,
}

impl<'a> Layer<'a> {
    fn load(profile: &Path, caller: &Caller<'a>, name: &str) -> ResultOf<Self> {
        let root = profile.join("memory");
        let layer = match name {
            "global" => Self {
                name: "global",
                project: None,
                dir: root.join("global"),
            },
            "project" => {
                let project = caller.project.ok_or(DENIED)?;
                Self {
                    name: "project",
                    project: Some(project),
                    dir: root.join("projects").join(storage::project_name(project)?),
                }
            }
            _ => return Err(DENIED),
        };
        layer.validate(profile)?;
        Ok(layer)
    }
}

pub fn call(
    profile: &Path,
    projects: &[(String, String)],
    session: &str,
    name: &str,
    args: &Map<String, Value>,
    allow_write: bool,
) -> ResultOf<Value> {
    let schema = schema(name).ok_or("unsupported_op")?;
    if args
        .keys()
        .any(|key| schema["properties"].get(key).is_none())
    {
        return Err("unexpected_field");
    }
    let writing = !matches!(name, "list_memories" | "read_memory");
    if writing && !allow_write {
        return Err(DENIED);
    }
    let _guard = super::catalog::session_write_guard()?;
    let session = caller(profile, projects, session)?;
    let layer = value(args, "layer")?;
    if name == "list_memories" {
        let offset = args
            .get("offset")
            .map(|v| {
                v.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or(INVALID)
            })
            .transpose()?
            .unwrap_or(0);
        let query = value(args, "query")?.unwrap_or("");
        if query.encode_utf16().count() > 200 {
            return Err(INVALID);
        }
        let query = folded(query);
        let words: Vec<_> = query.split_whitespace().collect();
        let names = match layer {
            Some(name) => vec![name],
            None if session.project.is_some() => vec!["project", "global"],
            None => vec!["global"],
        };
        let mut pages = Vec::new();
        for name in names {
            let layer = Layer::load(profile, &session, name)?;
            let items: Vec<_> = layer
                .entries()?
                .into_iter()
                .filter(|entry| {
                    if words.is_empty() {
                        return true;
                    }
                    let text = folded(&format!(
                        "{}\n{}\n{}\n{}",
                        entry.id, entry.title, entry.description, entry.body
                    ));
                    words.iter().all(|word| text.contains(word))
                })
                .collect();
            let total = items.len();
            let items: Vec<_> = items
                .into_iter()
                .skip(offset)
                .take(PAGE)
                .map(|e| {
                    json!({
                        "id":e.id,"title":e.title,"description":e.description,"updatedAt":e.updated
                    })
                })
                .collect();
            let next = offset.saturating_add(items.len());
            pages.push(json!({"layer":name,"items":items,"offset":offset,"total":total,"hasMore":next<total,"nextOffset":(next<total).then_some(next)}));
        }
        return Ok(json!({"layers":pages}));
    }
    let name_layer = layer
        .or_else(|| (name == "remember").then_some("project"))
        .ok_or(INVALID)?;
    let layer = Layer::load(profile, &session, name_layer)?;
    let id = value(args, "id")?;
    if name != "remember" && !id.is_some_and(valid_id) {
        return Err(INVALID);
    }
    if name == "read_memory" {
        let entry = layer.read(id.ok_or(INVALID)?)?.ok_or("not_found")?;
        return Ok(
            json!({"layer":layer.name,"id":entry.id,"title":entry.title,"description":entry.description,"body":entry.body,
            "createdAt":entry.created,"updatedAt":entry.updated}),
        );
    }
    let (old, new) = layer.prepare(name, id, args)?;
    layer
        .commit(profile, &session, name, id, old, new)
        .map(|(reply, _)| reply)
}
