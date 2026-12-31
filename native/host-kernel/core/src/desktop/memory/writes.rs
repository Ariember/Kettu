use super::*;
use std::fs;
use storage::Entry;

/// Only the opaque record ID is exposed to the thread.
#[derive(Default)]
pub struct Journal;

const MAX_AGE: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_RECORDS: usize = 500;

fn timestamp(key: &str) -> Option<i64> {
    let (prefix, nonce) = key.split_once('-')?;
    if prefix.len() != 9
        || nonce.len() != 8
        || !prefix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        || !nonce
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    i64::from_str_radix(prefix, 36).ok()
}

fn prune(dir: &Path, now: i64) -> ResultOf<()> {
    let mut ids = vec![];
    for item in fs::read_dir(dir).map_err(|_| FAILED)? {
        let file = item.map_err(|_| FAILED)?;
        let name = file.file_name();
        let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json")) else {
            continue;
        };
        if let Some(at) = timestamp(id) {
            ids.push((at, id.to_owned()));
        }
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    for (i, (at, id)) in ids.into_iter().enumerate() {
        if i >= MAX_RECORDS || at < now - MAX_AGE {
            let file = dir.join(format!("{id}.json"));
            if store::check_regular_file_or_missing(&file).map_err(|_| DENIED)? {
                fs::remove_file(file).map_err(|_| FAILED)?;
            }
        }
    }
    Ok(())
}

fn record(profile: &Path, now: i64, value: &Value) -> ResultOf<String> {
    let dir = profile.join("memory/undo");
    store::ensure_private_dir(profile, &dir)?;
    let mut prefix = [b'0'; 9];
    let mut time = now;
    for digit in prefix.iter_mut().rev() {
        *digit = b"0123456789abcdefghijklmnopqrstuvwxyz"[(time % 36) as usize];
        time /= 36;
    }
    let mut random = [0; 4];
    getrandom::fill(&mut random).map_err(|_| FAILED)?;
    let key = format!(
        "{}-{:08x}",
        std::str::from_utf8(&prefix).map_err(|_| FAILED)?,
        u32::from_be_bytes(random)
    );
    let file = dir.join(format!("{key}.json"));
    if store::check_regular_file_or_missing(&file).map_err(|_| DENIED)? {
        return Err("conflict");
    }
    store::write_file_atomic(&file, value.to_string().as_bytes())?;
    if let Err(reason) = prune(&dir, now) {
        eprintln!("Memory undo cleanup failed ({reason})");
    }
    Ok(key)
}

fn fingerprint(entry: &Entry) -> String {
    store::sha256_hex(entry.raw.as_bytes())
}

impl Journal {
    pub fn write(
        &mut self,
        profile: &Path,
        projects: &[(String, String)],
        session: &str,
        name: &str,
        args: &Map<String, Value>,
        direct_global: bool,
    ) -> ResultOf<(Value, Value)> {
        let _guard = super::super::catalog::session_write_guard()?;
        let actor = caller(profile, projects, session)?;
        let action = match name {
            "remember" => "remember",
            "update_memory" => "update",
            "forget_memory" => "forget",
            _ => return Err(INVALID),
        };
        let schema = schema(name).ok_or(INVALID)?;
        if args.keys().any(|k| schema["properties"].get(k).is_none()) {
            return Err(INVALID);
        }
        let scope = value(args, "layer")?
            .or_else(|| (name == "remember").then_some("project"))
            .ok_or(INVALID)?;
        let layer = Layer::load(profile, &actor, scope)?;
        let id = value(args, "id")?;
        if name != "remember" && !id.is_some_and(valid_id) {
            return Err(INVALID);
        }
        let (old, new) = layer.prepare(name, id, args)?;
        let title = &new.as_ref().or(old.as_ref()).ok_or(INVALID)?.title;
        let mut entry = json!({"kind":"memory","layer":scope,"action":action,"memoryId":id,
            "title":title,"status":"proposed","undo":null,"draft":null});
        if scope == "global" && !direct_global {
            if let Some(draft) = new {
                entry["draft"] =
                    json!({"title":draft.title,"description":draft.description,"body":draft.body});
            }
            entry["expected"] = json!(old.as_ref().map(fingerprint));
            return Ok((
                json!({"status":"proposed","saved":false,"layer":scope}),
                entry,
            ));
        }
        let removed = new.is_none();
        let (mut result, revision) = layer.commit(profile, &actor, name, id, old.clone(), new)?;
        let id = result["id"].as_str().ok_or(FAILED)?.to_owned();
        let mut undo = json!({"version":1,"layer":scope,"session":session,"project":layer.project,"memoryId":id,
            "before":old.as_ref().map(|e|e.raw.as_str()),"after":null});
        undo[if removed { "deletionRevision" } else { "after" }] = json!(revision);
        match record(profile, result["updatedAt"].as_i64().ok_or(FAILED)?, &undo) {
            Ok(key) => entry["undo"] = json!(key),
            Err(reason) => {
                eprintln!("Could not record memory undo ({reason})");
                result["undoAvailable"] = json!(false);
            }
        }
        entry["status"] = json!("written");
        entry["memoryId"] = json!(id);
        Ok((result, entry))
    }

    pub fn decide(
        &mut self,
        profile: &Path,
        projects: &[(String, String)],
        session: &str,
        entry: &mut Value,
        decision: &str,
    ) -> ResultOf<()> {
        let _guard = super::super::catalog::session_write_guard()?;
        let actor = caller(profile, projects, session)?;
        let scope = entry["layer"].as_str().ok_or(INVALID)?;
        let layer = Layer::load(profile, &actor, scope)?;
        let id = entry["memoryId"].as_str();
        if id.is_some_and(|s| !valid_id(s)) {
            return Err(INVALID);
        }
        match (entry["status"].as_str(), decision) {
            (Some("proposed"), "skip") => entry["status"] = json!("declined"),
            (Some("proposed"), "remember") if scope == "global" => {
                let action = match entry["action"].as_str() {
                    Some("remember") if id.is_none() => "remember",
                    Some("update") if id.is_some() => "update_memory",
                    Some("forget") if id.is_some() => "forget_memory",
                    _ => return Err(INVALID),
                };
                let empty = Map::new();
                let args = entry["draft"].as_object().unwrap_or(&empty);
                let (old, new) = layer.prepare(action, id, args)?;
                if entry["expected"] != json!(old.as_ref().map(fingerprint)) {
                    return Err("conflict");
                }
                let (result, _) = layer.commit(profile, &actor, action, id, old, new)?;
                entry["memoryId"] = result["id"].clone();
                entry["status"] = json!("accepted");
            }
            (Some("written"), "undo") => {
                let id = id.ok_or(INVALID)?;
                let key = entry["undo"].as_str().ok_or(INVALID)?;
                let at = timestamp(key).ok_or("not_found")?;
                if at < jiff::Timestamp::now().as_millisecond() - MAX_AGE {
                    return Err("not_found");
                }
                let dir = profile.join("memory/undo");
                if !store::check_dir_or_missing(&dir).map_err(|_| DENIED)? {
                    return Err("not_found");
                }
                let file = dir.join(format!("{key}.json"));
                let bytes = store::read_checked_file(&file, 256 * 1024)
                    .map_err(|_| FAILED)?
                    .ok_or("not_found")?;
                let undo: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
                if undo["version"] != 1
                    || undo["layer"] != scope
                    || undo["project"] != json!(layer.project)
                    || undo["memoryId"] != id
                    || !undo["botId"].is_null()
                    || (!undo["session"].is_null() && undo["session"] != session)
                {
                    return Err(DENIED);
                }
                let current = layer.read(id)?;
                match (&current, undo.get("after")) {
                    (Some(e), Some(hash)) if *hash == fingerprint(e) => {}
                    (None, Some(Value::Null))
                        if undo["deletionRevision"].is_null()
                            || undo["deletionRevision"] == layer.deletion_revision(id)? => {}
                    _ => return Err("conflict"),
                }
                let prior = match undo.get("before") {
                    Some(Value::Null) if current.is_some() => None,
                    Some(Value::String(raw)) => {
                        Some(layer.parse_entry(id, raw.clone(), Some(at))?)
                    }
                    _ => return Err(INVALID),
                };
                layer.commit(profile, &actor, "undo", Some(id), current, prior)?;
                if fs::remove_file(file).is_err() {
                    eprintln!("Could not remove the used memory undo record.");
                }
                entry["status"] = json!("undone");
                entry["undo"] = Value::Null;
            }
            _ => return Err("conflict"),
        }
        Ok(())
    }
}
