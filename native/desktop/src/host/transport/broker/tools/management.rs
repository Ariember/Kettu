//! Desktop tool projections deliberately omit file paths, arbitrary settings and secrets.
use super::*;
use std::collections::HashSet;

pub(super) fn schema(name: &str) -> Option<Value> {
    let text = json!({"type":"string","minLength":1,"maxLength":200});
    let flag = json!({"type":"boolean"});
    let (fields, required) = match name {
        "find_settings" => (json!({"query":{"type":"string","maxLength":200}}), vec![]),
        "open_settings" => (json!({"id":text}), vec!["id"]),
        "list_extensions" => (
            json!({"kind":{"type":"string","enum":["skill","theme"]}}),
            vec![],
        ),
        "search_marketplace" => (
            json!({"query":text,"kind":{"type":"string","enum":["skill","mcp"]},"limit":{"type":"integer","minimum":1,"maximum":50}}),
            vec![],
        ),
        "change_settings" | "switch_extension" | "switch_mcp_servers" => {
            let (props, keys) = match name {
                "change_settings" => (
                    json!({"id":text,"value":{"anyOf":[flag,{"type":"number"},text]}}),
                    vec!["id", "value"],
                ),
                "switch_extension" => (
                    json!({"id":text,"kind":{"type":"string","enum":["skill","theme"]},"use":{"type":"boolean","enum":[true]},"enabled":flag}),
                    vec!["id", "kind"],
                ),
                _ => (
                    json!({"server":text,"on":flag,"tool":text}),
                    vec!["server", "on"],
                ),
            };
            (
                json!({"changes":{"type":"array","minItems":1,"maxItems":if name=="switch_extension"{1}else{20},
                "items":{"type":"object","properties":props,"required":keys,"additionalProperties":false}}}),
                vec!["changes"],
            )
        }
        _ => return None,
    };
    Some(
        json!({"type":"object","properties":fields,"required":required,"additionalProperties":false}),
    )
}

const FIELDS: &[(&str, &str, &str)] = &[
    ("general", "language", "language"),
    ("general", "send-key", "sendKey"),
    ("general", "running-send", "runningSend"),
    ("general", "restore", "restoreLastSession"),
    ("general", "prompt-suggestions", "promptSuggestions"),
    ("general", "confirm-quit", "confirmQuitWhileRunning"),
    (
        "general",
        "auto-resume-after-update",
        "autoResumeAfterUpdate",
    ),
    ("general", "session-titles", "sessionTitles"),
    ("general", "reply-cards", "replyCards"),
    ("appearance", "color-mode", "theme"),
    ("appearance", "code-ligatures", "codeLigatures"),
    ("appearance", "code-block-wrap", "codeBlockWrap"),
    ("appearance", "code-block-expand", "codeBlockExpand"),
    ("appearance", "conversation-width", "conversationWidth"),
    ("appearance", "ui-size", "uiSize"),
    ("appearance", "text-size", "textSize"),
    ("appearance", "code-size", "codeSize"),
    ("appearance", "zoom", "zoom"),
    ("appearance", "reduce-motion", "reduceMotion"),
    ("appearance", "sidebar-style", "sidebarStyle"),
    ("appearance", "sidebar-hover", "sidebarHover"),
    ("appearance", "sidebar-auto-follow", "sidebarAutoFollow"),
    ("appearance", "sidebar-activity-time", "sidebarActivityTime"),
    ("appearance", "background-motion", "backgroundMotion"),
    ("appearance", "power-saving", "powerSaving"),
    ("appearance", "effort-glow", "effortGlow"),
    ("appearance", "effort-style", "effortStyle"),
    ("appearance", "new-session-glow", "newSessionGlow"),
    ("notifications", "permission", "permission"),
    ("notifications", "turn-ended", "turnEnded"),
    ("notifications", "routines", "routines"),
    ("notifications", "error", "error"),
    ("notifications", "sub-sessions", "subSessions"),
    ("notifications", "bot-work", "botWork"),
    ("notifications", "updates", "updates"),
    ("notifications", "plan-limits", "planLimits"),
    ("notifications", "sound", "sound"),
    ("notifications", "badge", "badge"),
    ("terminal", "font-size", "fontSize"),
    ("terminal", "ctrl-copy-paste", "ctrlCopyPaste"),
    ("browser", "isolate-tabs", "isolateTabs"),
    ("browser", "auto-close-tabs", "autoCloseTabs"),
    ("browser", "idle-detach", "idleDetach"),
    ("git", "fetch", "backgroundFetch"),
    ("git", "new-session-workspace", "newSessionWorkspace"),
];

fn choices(field: &str) -> Value {
    match field {
        "language" => json!(["system", "en", "zh-CN"]),
        "theme" => json!(["system", "light", "dark"]),
        "sendKey" => json!(["enter", "mod-enter"]),
        "runningSend" => json!(["queue", "steer", "quickReply"]),
        "conversationWidth" => json!(["standard", "wide"]),
        "sidebarStyle" => json!(["classic", "activity"]),
        "reduceMotion" => json!(["system", "always"]),
        "idleDetach" => json!(["immediate", "60s", "5m", "manual"]),
        _ => Value::Null,
    }
}

pub(in super::super) fn find_settings(settings: &Value, query: &str) -> Value {
    let query = query.to_lowercase();
    let rows: Vec<_> = FIELDS
        .iter()
        .filter_map(|&(section, key, field)| {
            let id = format!("{section}.{key}");
            let value = settings.get(section)?.get(field)?;
            if !value.is_boolean() && !value.is_string() && !value.is_number() {
                return None;
            }
            let mut options = choices(field);
            if value.is_boolean() {
                options = json!([true, false]);
            }
            let words = format!("{id} {field} {options}")
                .replace('-', " ")
                .to_lowercase();
            query
                .split_whitespace()
                .all(|w| words.contains(w) || id.contains(w))
                .then(|| json!({"id":id,"value":value,"options":options,"changeable":true}))
        })
        .collect();
    json!({"settings":rows})
}

fn patch(changes: &[Value]) -> ResultOf<Value> {
    let mut patch = json!({});
    let mut seen = HashSet::new();
    for change in changes {
        let id = change["id"].as_str().ok_or("invalid_request")?;
        if !seen.insert(id) {
            return Err("conflict");
        }
        let (section, key) = id.split_once('.').ok_or("invalid_request")?;
        let (_, _, field) = FIELDS
            .iter()
            .find(|(s, k, _)| *s == section && *k == key)
            .ok_or("operation_restricted")?;
        patch[section][*field] = change["value"].clone();
    }
    Ok(patch)
}

fn extensions(path: &Path, local: &Local, kind: Option<&str>) -> ResultOf<Vec<Value>> {
    let mut entries = vec![];
    if kind != Some("theme") {
        let rows = market::service(path, &local.raw, &json!({"action":"skills.state"}))?;
        for (field, builtin) in [("installed", false), ("builtin", true)] {
            for row in rows[field].as_array().ok_or("request_failed")? {
                entries.push(json!({"kind":"skill","name":row["name"],"id":if builtin {&row["name"]}else{&row["id"]},
                    "builtin":builtin,"enabled":if builtin {&row["enabled"]}else{&row["on"]}}));
            }
        }
    }
    if kind != Some("skill") {
        for mut item in settings::installed_themes(path)? {
            item["active"] = json!(local.settings["appearance"]["colorTheme"] == item["id"]);
            entries.push(item);
        }
    }
    Ok(entries)
}

fn cached_catalog(path: &Path, local: &Local, args: &Value) -> ResultOf<Value> {
    let overview = market::service(path, &local.raw, &json!({"action":"overview"}))?;
    let filter = args["query"].as_str().unwrap_or_default().to_lowercase();
    let mut hits = vec![];
    let sections = overview["catalog"]["sections"]
        .as_array()
        .ok_or("request_failed")?;
    for (kind, items) in std::iter::once(("skill", &overview["skills"]["catalog"]))
        .chain(sections.iter().map(|s| ("mcp", &s["items"])))
    {
        if args["kind"].as_str().is_some_and(|k| k != kind) {
            continue;
        }
        for item in items.as_array().ok_or("request_failed")? {
            let haystack = ["id", "title", "name", "publisher", "description"]
                .iter()
                .filter_map(|k| item[*k].as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if filter
                .split_whitespace()
                .all(|word| haystack.contains(word))
            {
                hits.push(json!({"kind":kind,"id":item["id"],"name":item["title"],"description":item["description"],"official":item["official"],"publisher":item["publisher"]}));
            }
        }
    }
    let total = hits.len();
    hits.truncate(args["limit"].as_u64().unwrap_or(20) as usize);
    Ok(json!({"source":"cached","items":hits,"total":total}))
}

fn apply_patch(local: &mut Local, path: &Path, patch: Value) -> ResultOf<()> {
    let (_, state) = settings::service(
        path,
        &local.raw,
        &local.settings,
        &json!({"action":"patch","patch":patch}),
        local.system_zh,
        local.launch_zh,
    )?;
    (local.raw, local.settings) = state.ok_or("request_failed")?;
    local.reschedule(path);
    Ok(())
}

fn apply_switch(local: &mut Local, path: &Path, change: &Value) -> ResultOf<()> {
    let entries = extensions(path, local, change["kind"].as_str())?;
    let mut matching = entries
        .iter()
        .filter(|i| i["id"] == change["id"] || i["name"] == change["id"]);
    let row = matching.next().ok_or("not_found")?;
    if matching.next().is_some() {
        return Err("conflict");
    }
    if change["kind"] == "theme" {
        if change["use"] != true || !change["enabled"].is_null() {
            return Err("invalid_request");
        }
        return apply_patch(local, path, json!({"appearance":{"colorTheme":row["id"]}}));
    }
    if !change["use"].is_null() || !change["enabled"].is_boolean() {
        return Err("invalid_request");
    }
    let data = if row["builtin"] == true {
        json!({"action":"skills.setBuiltinEnabled","name":row["name"],"enabled":change["enabled"]})
    } else {
        json!({"action":"skills.setEnabled","skillId":row["id"],"enabled":change["enabled"]})
    };
    let (_, next) = market::service_with_raw(path, &local.raw, &data)?;
    if let Some(next) = next {
        local.raw = next
    }
    Ok(())
}

fn open_target(settings: &Value, session: &str, args: &Value) -> ResultOf<Value> {
    let id = args["id"].as_str().ok_or("invalid_request")?;
    let (section, _) = id.split_once('.').ok_or("invalid_request")?;
    if !find_settings(settings, "")["settings"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["id"] == id))
    {
        return Err("operation_restricted");
    }
    Ok(json!({"event":"openSection","session":session,"section":section,"id":id}))
}

pub(super) fn call(
    path: &Path,
    session: &str,
    local: &mut Local,
    resume: &Resume,
    responses: &Sender<Event>,
    name: &str,
    args: &Value,
    generation: u64,
    cancel: CancelToken,
    deferred: &mut Option<Deferred>,
) -> ResultOf<Value> {
    let title = match name {
        "find_settings" => {
            return Ok(find_settings(
                &local.settings,
                args["query"].as_str().unwrap_or_default(),
            ));
        }
        "list_extensions" => {
            return Ok(json!({"extensions":extensions(path,local,args["kind"].as_str())?}));
        }
        "search_marketplace" => return cached_catalog(path, local, args),
        "open_settings" => "Open an Oinas settings row",
        "change_settings" => "Change Oinas settings",
        "switch_extension" => "Change an installed extension",
        "switch_mcp_servers" => "Change MCP server access",
        _ => return Err("invalid_request"),
    };
    let open = if name == "open_settings" {
        Some(open_target(&local.settings, session, args)?)
    } else {
        None
    };
    let changes = if open.is_some() {
        vec![args.clone()]
    } else {
        args["changes"].as_array().ok_or("invalid_request")?.clone()
    };
    let prepared = if name == "change_settings" {
        Some(patch(&changes)?)
    } else {
        None
    };
    let name = name.to_string();
    let detail = serde_json::to_string_pretty(&changes).map_err(|_| "invalid_request")?;
    if detail
        .chars()
        .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err("invalid_request");
    }
    let original = local.raw.clone();
    let pending=local.turns.ask_action(generation,title.into(),detail,resume,responses,cancel.clone(),
        Box::new(move |local,path,_,_,responses| {
            let (current,agent,_,_)=local.turns.grant(generation).ok_or("session_closed")?;
            if local.raw!=original || settings::load_settings(path,local.system_zh,local.launch_zh)?.0!=original {return Err("conflict")}
            if !market::native_tools(path,&local.raw,agent)?.is_some_and(|tools|tools.iter().any(|t|t["name"]==name)){return Err("operation_restricted")}
            if let Some(event)=open {
                if event["session"] != current {return Err("session_closed")}
                services::notify(responses,"settings",vec![event])?;
                return Ok(json!({"requested":true,"id":changes[0]["id"]}));
            }
            if let Some(patch)=prepared {apply_patch(local,path,patch)?;}
            else if name=="switch_extension" {apply_switch(local,path,&changes[0])?;}
            else {local.raw=market::switch_servers(path,&original,&changes)?;}
            if name=="change_settings" || name=="switch_extension" && changes[0]["kind"]=="theme" {
                services::notify(responses,"settings",vec![json!({"event":"updated","settings":local.settings,"revision":local.settings["revision"]})])?;
            }
            Ok(json!({"applied":true,"changes":changes}))
        }))?;
    *deferred = Some(Box::new(move || result(await_action(pending, &cancel))));
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_navigation_only_targets_listed_rows_in_the_calling_session() {
        let settings = json!({"general":{"sendKey":"enter","private":"hidden"}});
        assert_eq!(
            open_target(&settings, "s1", &json!({"id":"general.send-key"})).unwrap(),
            json!({"event":"openSection","session":"s1","section":"general","id":"general.send-key"})
        );
        assert_eq!(
            open_target(&settings, "s1", &json!({"id":"general.private"})),
            Err("operation_restricted")
        );
    }

    #[test]
    fn setting_projection_and_patch_deny_unknown_keys_and_duplicates() {
        let raw = json!({"general":{"language":"en","private":"abc"},"appearance":{"theme":"light"},"key":"hidden"});
        let list = find_settings(&raw, "");
        assert_eq!(list["settings"].as_array().unwrap().len(), 2);
        assert!(!list.to_string().contains("abc"));
        assert_eq!(
            find_settings(&raw, "dark")["settings"][0]["id"],
            "appearance.color-mode"
        );
        let row = json!({"id":"appearance.color-mode","value":"dark"});
        assert_eq!(
            patch(std::slice::from_ref(&row)).unwrap(),
            json!({"appearance":{"theme":"dark"}})
        );
        assert_eq!(patch(&[row.clone(), row]), Err("conflict"));
        assert_eq!(
            patch(&[json!({"id":"general.private","value":"v"})]),
            Err("operation_restricted")
        );
    }
}
