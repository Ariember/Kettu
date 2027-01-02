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
            let live = selection["levels"].get(model);
            if live.is_none()
                && cache["noLevels"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == model))
            {
                continue;
            }
            let level = live.or_else(|| cache["levels"].get(model));
            if draft
                && level.is_none()
                && cache["config"].as_array().is_some_and(|options| {
                    options.iter().any(|o| {
                        o["category"] == "model" && o["type"] == "select" && o["value"] != model
                    })
                })
            {
                continue;
            }
            level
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
        let locked = stored["locked"] == true
            || cached["locked"] == true
            || level.is_some_and(|v| v["locked"] == true);
        let value = if draft {
            // A per-model map, even an empty one, supersedes the old global pick.
            let remembered = if let Some(saved) = cache.get("rememberedEfforts") {
                saved[model].as_str()
            } else {
                level
                    .and_then(|v| v["id"].as_str())
                    .or_else(|| cached["id"].as_str())
                    .and_then(|id| cache["remembered"][id].as_str())
            };
            let offered = |v: &&str| choices.iter().any(|c| c["value"] == *v || c["id"] == *v);
            let initial = level.unwrap_or(&cached)["value"].as_str().filter(|_| {
                cache["provisional"] != true || selection["levels"].get(model).is_some()
            });
            controls["effort"]
                .as_str()
                .filter(|_| !locked)
                .filter(offered)
                .or_else(|| remembered.filter(|_| !locked).filter(offered))
                .or(initial)
        } else {
            controls[kind]
                .as_str()
                .or_else(|| selection[kind].as_str())
                .or_else(|| level.and_then(|v| v["value"].as_str()))
                .or_else(|| cached["value"].as_str())
        };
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
        let disabled = locked
            || (controls["running"] == true
                && (stored["idleOnly"] == true || cached["idleOnly"] == true))
            || stored["pending"]["wait"] == "restarting";
        out.push(json!({"kind":kind,"disabled":disabled,"locked":locked,"choices":items}));
    }
    Ok(out)
}

fn draft_controls(selection: &Value, model: &Value) -> Value {
    let mut state = json!({"agent":selection["id"],"model":model});
    if selection["draftModel"] == *model {
        state["effort"] = selection["draftEffort"].clone();
    }
    state
}

pub(in super::super) fn draft_effort(
    profile: &Path,
    selection: &Value,
    model: Option<&str>,
) -> ResultOf<Option<String>> {
    let cache = edits::cached_options(
        profile,
        selection["id"].as_str().ok_or("agent_unavailable")?,
    )?;
    let controls = draft_controls(selection, &json!(model));
    let groups = groups(selection, &controls, &cache, true)?;
    let selected = groups
        .iter()
        .find(|g| g["kind"] == "effort")
        .and_then(|g| g["choices"].as_array())
        .and_then(|items| items.iter().find(|item| item["selected"] == true))
        .and_then(|item| item["id"].as_str());
    if let Some(picked) = controls["effort"].as_str()
        && selected != Some(picked)
    {
        return Err("conflict");
    }
    Ok(selected.map(str::to_owned))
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
            (selection.clone(), draft_controls(selection, model))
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
        // Reading a preview must not invalidate the composer's draft menu.
        let menu_key = (
            id,
            if !draft {
                MenuTarget::Session
            } else if data.get("preview").is_some() {
                MenuTarget::Preview
            } else {
                MenuTarget::Draft
            },
        );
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
                .insert(menu_key, (revision.clone(), scope));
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
            .get(&menu_key)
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
        self.turn_edits.menus.remove(&menu_key);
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
                menu_key,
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
        if kind == "model" {
            let agent = writer.agent.clone();
            self.remember_selection(path, session, &agent, Some(value), responses);
        }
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
    fn draft_effort_matches_the_menu_on_first_send_without_a_manual_pick() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("state")).unwrap();
        let file = root.path().join("state/agent-options.json");
        let mut selection = json!({"id":"codex","model":"astra"});
        let mut cache = json!({
            "config":[{"category":"model","type":"select","value":"other"}],
            "levels":{"astra":{"id":"effort","value":"medium","choices":[
                {"value":"medium","name":"Medium"},{"value":"high","name":"High"}
            ]}},
            "remembered":{"effort":"high"}
        });
        let check = |selection: &Value, cache: &Value, expected: Option<&str>| {
            std::fs::write(
                &file,
                json!({"version":1,"agents":{"codex":cache}}).to_string(),
            )
            .unwrap();
            let controls = draft_controls(selection, &json!("astra"));
            let menu = groups(selection, &controls, cache, true).unwrap();
            let chosen = menu
                .iter()
                .flat_map(|group| group["choices"].as_array().unwrap())
                .find(|item| item["selected"] == true);
            assert_eq!(chosen.and_then(|item| item["id"].as_str()), expected);
            assert_eq!(
                draft_effort(root.path(), selection, Some("astra"))
                    .unwrap()
                    .as_deref(),
                expected
            );
        };
        check(&selection, &cache, Some("high"));
        cache["rememberedEfforts"] = json!({"other":"high"});
        check(&selection, &cache, Some("medium"));
        cache["rememberedEfforts"]["astra"] = json!("unsupported");
        check(&selection, &cache, Some("medium"));
        cache["rememberedEfforts"]["astra"] = json!("high");
        check(&selection, &cache, Some("high"));
        selection["draftModel"] = json!("astra");
        selection["draftEffort"] = json!("medium");
        check(&selection, &cache, Some("medium"));
        selection["draftModel"] = json!("other");
        check(&selection, &cache, Some("high"));
        cache["noLevels"] = json!(["astra"]);
        check(&selection, &cache, None);
        selection["draftModel"] = json!("astra");
        assert_eq!(
            draft_effort(root.path(), &selection, Some("astra")),
            Err("conflict")
        );
    }

    #[test]
    fn previewing_another_agent_keeps_the_draft_effort_editable() {
        let root = tempfile::tempdir().unwrap();
        let path = resolve_profile(Some(root.path()), false).unwrap();
        let _lock = ProfileLock::acquire(&path).unwrap();
        let mut local = Local::load(Target::Live { zh: false }, &path).unwrap();
        let mut resume = Resume::new(None);
        let (responses, _events) = async_channel::unbounded();
        resume
            .rows
            .insert("0".into(), json!({"op":"checkagent","agent":"codex"}));
        local.draft_agents.insert(
            0,
            json!({
                "id":"codex","model":"astra","levels":{"astra":{"value":"medium","choices":[
                    {"value":"medium","name":"Medium"},{"value":"high","name":"High"}
                ]}}
            }),
        );
        let draft = local
            .options(&path, &resume, 0, &json!({"action":"draft"}), &responses)
            .unwrap();
        assert_eq!(draft["groups"][0]["choices"][0]["selected"], true);
        local.preview = Some(selection::Preview {
            request: json!({"id":0,"token":2}),
            agent: json!({"id":"antigravity"}),
        });
        local
            .options(
                &path,
                &resume,
                0,
                &json!({"action":"draft","preview":2}),
                &responses,
            )
            .unwrap();
        let updated = local
            .options(
                &path,
                &resume,
                0,
                &json!({
                    "action":"setDraft","kind":"effort","revision":draft["revision"],"index":1
                }),
                &responses,
            )
            .unwrap();
        assert_eq!(updated["groups"][0]["choices"][1]["selected"], true);
        assert_eq!(
            draft_effort(&path, &local.draft_agents[&0], Some("astra"))
                .unwrap()
                .as_deref(),
            Some("high")
        );
    }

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
