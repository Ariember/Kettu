use super::*;
use std::collections::HashSet;

fn safe(value: &str) -> bool {
    !value.trim().is_empty()
        && value.encode_utf16().count() <= 256
        && !value.chars().any(char::is_control)
}

fn groups(selection: &Value, controls: &Value, cache: &Value, draft: bool) -> ResultOf<Vec<Value>> {
    let mut out = Vec::new();
    let model = controls["pending"]["model"]
        .as_str()
        .or_else(|| controls["model"].as_str())
        .or_else(|| selection["model"].as_str())
        .unwrap_or_default();
    for (kind, category, list) in [
        ("model", "model", "models"),
        ("mode", "mode", "modes"),
        ("effort", "thought_level", ""),
    ] {
        if draft && kind != "effort" {
            continue;
        }
        let option = |config: &Value| -> ResultOf<Value> {
            let mut found = config
                .as_array()
                .into_iter()
                .flatten()
                .filter(|o| o["category"] == category && o["type"] == "select");
            let one = found.next().cloned().unwrap_or_default();
            if found.next().is_some() {
                return Err("operation_restricted");
            }
            Ok(one)
        };
        let stored = option(&controls["config"])?;
        let cached = option(&cache["config"])?;
        let level = if kind == "effort" {
            selection["levels"]
                .get(model)
                .or_else(|| cache["levels"].get(model))
        } else {
            None
        };
        let source = level
            .or_else(|| {
                selection
                    .get(list)
                    .filter(|a| a.as_array().is_some_and(|v| !v.is_empty()))
            })
            .or_else(|| cached.get("choices"))
            .unwrap_or(&stored["choices"]);
        let choices = source.as_array().or_else(|| source["choices"].as_array());
        let Some(choices) = choices else { continue };
        let value = controls[kind]
            .as_str()
            .or_else(|| selection[kind].as_str())
            .or_else(|| level.and_then(|v| v["value"].as_str()))
            .or_else(|| cached["value"].as_str());
        let pending = controls["pending"][kind].as_str();
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for choice in choices {
            let id = choice["id"]
                .as_str()
                .or_else(|| choice["value"].as_str())
                .filter(|v| safe(v))
                .ok_or("operation_restricted")?;
            if !seen.insert(id) {
                return Err("operation_restricted");
            }
            let name = choice["name"].as_str().filter(|s| safe(s)).unwrap_or(id);
            let mut item =
                json!({"id":id,"name":name,"selected":Some(id)==value,"pending":Some(id)==pending});
            if kind == "mode" {
                if history::is_full_access_mode(id, controls["agent"].as_str().unwrap_or_default())
                    || choice["fullAccess"] == true
                {
                    item["fullAccess"] = json!(true)
                }
                if let Some(look) = choice.get("look") {
                    item["look"] = look.clone()
                }
            }
            if !draft
                && kind == "model"
                && selection["models"].is_array()
                && let Some(origin) = choice.get("origin")
            {
                item["origin"] = origin.clone()
            }
            items.push(item);
        }
        if items.is_empty() {
            continue;
        }
        let locked = stored["locked"] == true || cached["locked"] == true;
        let disabled = locked
            || (controls["running"] == true
                && (stored["idleOnly"] == true || cached["idleOnly"] == true))
            || stored["pending"]["wait"] == "restarting";
        out.push(json!({"kind":kind,"disabled":disabled,"locked":locked,"choices":items}));
    }
    Ok(out)
}

fn menu(groups: &[Value], revision: &str) -> Value {
    let mut wire = groups.to_vec();
    for group in &mut wire {
        for item in group["choices"].as_array_mut().unwrap() {
            item.as_object_mut().unwrap().remove("id");
        }
    }
    json!({"groups":wire,"revision":if wire.is_empty(){""}else{revision}})
}

impl Local {
    pub(super) fn options(
        &mut self,
        path: &Path,
        resume: &Resume,
        id: usize,
        data: &Value,
        responses: &Sender<Event>,
    ) -> ResultOf<Value> {
        let action = data["action"].as_str().ok_or("invalid_request")?;
        let draft = matches!(action, "draft" | "setDraft");
        match action {
            "draft" => fields(data, &["model", "preview"])?,
            "setDraft" => fields(data, &["model", "preview", "kind", "index", "revision"])?,
            "list" => fields(data, &["epoch"])?,
            "set" => fields(data, &["epoch", "kind", "index", "revision", "confirmed"])?,
            _ => return Err("unsupported_op"),
        }
        let row = resume
            .rows
            .get(&id.to_string())
            .ok_or("invalid_session_id")?;
        let mut idle = None;
        let (selection, mut controls) = if draft {
            let selection = if let Some(token) = data.get("preview") {
                let token = uint(token)?;
                let p = self
                    .preview
                    .as_ref()
                    .filter(|p| token != 0 && p.request["id"] == id && p.request["token"] == token)
                    .ok_or("agent_unavailable")?;
                &p.agent
            } else {
                if row["op"] != "checkagent" {
                    return Err("agent_unavailable");
                }
                self.draft_agents.get(&id).ok_or("agent_unavailable")?
            };
            let model = data.get("model").unwrap_or(&selection["model"]);
            if data.get("model").is_some() && !model.as_str().is_some_and(safe) {
                return Err("invalid_request");
            }
            let mut state = json!({"agent":selection["id"],"model":model});
            if selection["draftModel"] == *model {
                state["effort"] = selection["draftEffort"].clone();
            }
            (selection.clone(), state)
        } else {
            let session = resume.bound(id).ok_or("invalid_session_id")?;
            let epoch = uint(&data["epoch"])?;
            if epoch == 0 || row["epoch"] != epoch {
                return Err("session_not_started");
            }
            let controls = if self.turns.owns(session) {
                self.turns.edit_writer(session, id)?.controls()
            } else {
                let writer = Writer::open(path, session)?;
                let controls = writer.controls();
                idle = Some(writer);
                controls
            };
            let agent = &controls["agent"];
            let selection = self
                .turn_edits
                .selections
                .get(session)
                .or_else(|| {
                    self.agents.as_ref()?["agents"]
                        .as_array()?
                        .iter()
                        .find(|v| v["id"] == *agent)
                })
                .filter(|s| s["id"] == *agent)
                .cloned()
                .unwrap_or_default();
            (selection, controls)
        };
        let cache =
            edits::cached_options(path, controls["agent"].as_str().ok_or("agent_unavailable")?)?;
        let current = groups(&selection, &controls, &cache, draft)?;
        let scope = json!([
            row,
            data["preview"],
            controls["model"],
            controls["running"],
            controls["waiting"],
            current
        ]);
        if matches!(action, "list" | "draft") {
            let revision = handle()?;
            self.turn_edits
                .menus
                .insert((id, draft), (revision.clone(), scope));
            return Ok(menu(&current, &revision));
        }
        let kind = match data.get("kind") {
            None if draft => "effort",
            Some(v) => v.as_str().ok_or("invalid_request")?,
            _ => return Err("invalid_request"),
        };
        if draft && kind != "effort" {
            return Err("invalid_request");
        }
        if data.get("confirmed").is_some_and(|c| c != true) {
            return Err("invalid_request");
        }
        if (kind == "mode") != (data["confirmed"] == true) {
            return Err("operation_restricted");
        }
        let index = uint(&data["index"])? as usize;
        let revision = data["revision"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 64)
            .ok_or("invalid_request")?;
        if !self
            .turn_edits
            .menus
            .get(&(id, draft))
            .is_some_and(|(rev, key)| rev == revision && *key == scope)
        {
            return Err("conflict");
        }
        let group = current
            .iter()
            .find(|v| v["kind"] == kind)
            .ok_or("invalid_request")?;
        if group["locked"] == true {
            return Err("operation_restricted");
        }
        if group["disabled"] == true {
            return Err("session_busy");
        }
        let item = &group["choices"][index];
        let value = item["id"].as_str().ok_or("invalid_request")?;
        if item["pending"] == true
            || (item["selected"] == true && controls["pending"][kind].is_null())
        {
            return Err("conflict");
        }
        self.turn_edits.menus.remove(&(id, draft));
        if draft {
            let target = if data.get("preview").is_some() {
                &mut self.preview.as_mut().ok_or("agent_unavailable")?.agent
            } else {
                self.draft_agents.get_mut(&id).ok_or("agent_unavailable")?
            };
            target["draftModel"] = controls["model"].clone();
            target["draftEffort"] = json!(value);
            controls["effort"] = json!(value);
            let updated = groups(&selection, &controls, &cache, true)?;
            let revision = handle()?;
            self.turn_edits.menus.insert(
                (id, draft),
                (
                    revision.clone(),
                    json!([row, data["preview"], controls["model"], null, null, updated]),
                ),
            );
            return Ok(menu(&updated, &revision));
        }
        let session = resume.bound(id).ok_or("invalid_session_id")?;
        let writer = match idle.as_mut() {
            Some(w) => w,
            None => self.turns.edit_writer(session, id)?,
        };
        let queued = writer.set_control(kind, value, now_ms() as u64)?;
        if !queued {
            self.refresh_edit(path, resume, id, responses)?
        }
        Ok(json!({"queued":queued}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn menu_omits_option_ids_and_marks_pending_and_locked() {
        let selection = json!({"models":[{"id":"hidden-id","name":"Name"}],"levels":{"hidden-id":{"choices":[{"value":"high","name":"High"}]}}});
        let controls = json!({"pending":{"model":"hidden-id"},"config":[{"type":"select","category":"model","locked":true}]});
        let groups = groups(&selection, &controls, &Value::Null, false).unwrap();
        let wire = menu(&groups, "revision");
        assert!(!wire.to_string().contains("hidden-id"));
        assert_eq!(wire["groups"][0]["choices"][0]["pending"], true);
        assert_eq!(wire["groups"][0]["disabled"], true);
        assert_eq!(wire["groups"][1]["kind"], "effort");
    }
}
