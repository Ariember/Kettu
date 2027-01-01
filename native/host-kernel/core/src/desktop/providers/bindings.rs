use super::*;

pub(super) fn protocols(h: &str) -> &'static [&'static str] {
    match h {
        "claude-code" => &["anthropic"],
        "codex" | "muse" => &["responses"],
        "opencode" | "pi" | "kilo" => &["anthropic", "chat", "responses"],
        "deepseek" | "fast-agent" | "codewhale" | "mistral-vibe" | "zcode" | "copilot" | "grok" => {
            &["chat", "responses", "anthropic"]
        }
        "gemini" => &["gemini"],
        "goose" | "junie" | "vtcode" | "qoder" | "qoder-cn" | "dimcode" | "kimchi" | "trae"
        | "cline" | "qwen" => &["chat", "responses", "anthropic", "gemini"],
        "deepagents" => &["anthropic", "responses"],
        "poolside" | "dirac" | "sigit" | "glm" | "minion" | "crow-cli" => &["chat"],
        "codebuddy" | "hermes" => &["chat", "responses"],
        "omp" | "minimax" | "kimi" => &["anthropic", "chat", "responses", "gemini"],
        "antigravity" => &["gemini", "chat"],
        "stakpak" => &["anthropic", "chat"],
        "droid" => &["anthropic", "responses", "chat"],
        _ => &[],
    }
}

fn carries(h: &str, proto: &str, p: &Value) -> bool {
    if h == "glm" {
        return false;
    }
    let Ok(url) = endpoint(&p["endpoints"][proto]) else {
        return false;
    };
    if h == "antigravity"
        && ((url.scheme() != "https" && !local(&json!({(proto):p["endpoints"][proto]})))
            || (proto == "chat" && !url.path().trim_end_matches('/').ends_with("/v1")))
    {
        return false;
    }
    if proto == "gemini"
        && matches!(h, "antigravity" | "goose" | "dimcode" | "qwen" | "kimi")
        && url
            .path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .is_some_and(|s| {
                s.starts_with('v')
                    && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
                    && s != "v1beta"
            })
    {
        return false;
    }
    if proto != "gemini" && p["authKind"] != "none" {
        let x = p["authKind"] == "x-api-key";
        if matches!(
            h,
            "goose" | "fast-agent" | "codewhale" | "vtcode" | "trae" | "stakpak" | "minimax"
        ) && x != (proto == "anthropic")
        {
            return false;
        }
        if matches!(
            h,
            "poolside"
                | "dirac"
                | "sigit"
                | "deepagents"
                | "muse"
                | "hermes"
                | "minion"
                | "crow-cli"
        ) && x
        {
            return false;
        }
        if matches!(h, "mistral-vibe" | "dimcode") && proto == "anthropic" && !x {
            return false;
        }
        if h == "droid" && proto != "anthropic" && x {
            return false;
        }
    }
    if let Some(headers) = p["headers"].as_object().filter(|hdr| !hdr.is_empty()) {
        if matches!(
            h,
            "vtcode"
                | "qoder"
                | "qoder-cn"
                | "stakpak"
                | "poolside"
                | "dirac"
                | "sigit"
                | "deepagents"
                | "trae"
                | "minion"
                | "crow-cli"
        ) || (h == "goose" && matches!(proto, "anthropic" | "gemini"))
        {
            return false;
        }
        for (key, v) in headers {
            let Some(value) = v.as_str() else {
                return false;
            };
            if (h == "goose" && value.contains(','))
                || (h == "qwen" && value.contains('$'))
                || (matches!(h, "droid" | "hermes" | "junie") && value.contains("\x24{"))
                || (h == "copilot" && key.eq_ignore_ascii_case("x-api-key"))
                || value.contains(['\r', '\n'])
            {
                return false;
            }
        }
    }
    true
}

pub(super) fn route(h: &str, p: &Value, convert: bool, model: Option<&Value>) -> Value {
    let mut supported = protocols(h);
    if h == "stakpak"
        && let Some(id) = model.and_then(|m| m["id"].as_str())
    {
        supported = if id.starts_with("anthropic/") || id.contains("claude") {
            &["anthropic"]
        } else if id.starts_with("openai/") || id.contains("gpt") {
            &["chat"]
        } else {
            &[]
        };
    }
    let status = &p["status"]["protocols"];
    let any_ok = PROTOCOLS
        .iter()
        .any(|k| p["endpoints"][*k].is_string() && status[*k]["status"] == "ok");
    let available = |k: &str| {
        p["endpoints"][k].is_string()
            && (!any_ok || !matches!(status[k]["status"].as_str(), Some("error" | "unsupported")))
            && model
                .and_then(|m| m["protocols"].as_array())
                .is_none_or(|items| items.is_empty() || items.iter().any(|v| v == k))
    };
    for &k in supported {
        if available(k) && carries(h, k, p) {
            return json!({"kind":"direct","protocol":k});
        }
    }
    if !PROTOCOLS.iter().any(|k| available(k)) {
        return json!({"kind":"unavailable","reason":"no-endpoints"});
    }
    if supported.is_empty() || matches!(h, "opencode" | "pi" | "deepseek") {
        return json!({"kind":"unavailable","reason":"no-compatible-protocol"});
    }
    let shared = supported.iter().copied().find(|k| available(k));
    let agent = shared.unwrap_or(supported[0]);
    let preference = match agent {
        "anthropic" => ["gemini", "chat", "responses"],
        "responses" => ["gemini", "chat", "anthropic"],
        "gemini" => ["chat", "anthropic", "responses"],
        _ => ["anthropic", "responses", "gemini"],
    };
    let upstream = shared.or_else(|| preference.into_iter().find(|k| available(k)));
    if !convert && shared.is_none() {
        json!({"kind":"unavailable","reason":"conversion-disabled","agentProtocol":agent,"upstreamProtocol":upstream})
    } else {
        json!({"kind":"convert","agentProtocol":agent,"upstreamProtocol":upstream})
    }
}

pub(super) fn project_agent(id: &str, info: &agents::RegisteredAgent, lib: &Library) -> Value {
    let cfg = &lib.assignments["agents"][id];
    let h = info.harness_id;
    let mut bindings = Vec::new();
    let mut compatible = Vec::new();
    let mut bound = HashSet::new();
    for b in cfg["bindings"].as_array().into_iter().flatten() {
        let Some(pid) = b["providerId"].as_str() else {
            continue;
        };
        let Ok(p) = lib.find(pid) else {
            continue;
        };
        if !bound.insert(pid) {
            continue;
        }
        let convert = b["convert"] != false;
        bindings.push(json!({"providerId":pid,"mainModel":model_id(&b["mainModel"]).ok(),
            "fastModel":model_id(&b["fastModel"]).ok(),"subagentModel":model_id(&b["subagentModel"]).ok(),
            "contextWindow":b["contextWindow"].as_u64(),"convert":convert,"terminalEnabled":b["terminal"]["enabled"]==true,
            "route":route(h,p,convert,None)}));
    }
    for p in lib.providers() {
        let convert = bindings
            .iter()
            .find(|b| b["providerId"] == p["id"])
            .is_none_or(|b| b["convert"] != false);
        let r = route(h, p, convert, None);
        if r["kind"] != "unavailable" || r["reason"] == "conversion-disabled" {
            compatible.push(json!({"providerId":p["id"],"route":r}));
        }
    }
    let def = &cfg["defaultSelection"];
    let default = if def["kind"] == "official" && cfg["officialDisabled"] != true {
        json!({"kind":"official"})
    } else if def["kind"] == "provider"
        && def["providerId"]
            .as_str()
            .is_some_and(|s| bound.contains(s))
    {
        json!({"kind":"provider","providerId":def["providerId"],"model":model_id(&def["model"]).ok()})
    } else {
        Value::Null
    };
    json!({"agentId":id,"name":info.name,"harnessId":h,"supportedProtocols":protocols(h),"supportsTerminalConfig":false,
        "officialDisabled":cfg["officialDisabled"]==true,"defaultSelection":default,"bindings":bindings,"compatibleProviders":compatible})
}

fn disconnect(cfg: &mut Value, pid: &str) -> ResultOf<()> {
    let bindings = cfg["bindings"].as_array_mut().ok_or(FAILED)?;
    if bindings
        .iter()
        .any(|b| b["providerId"] == pid && b["terminal"]["enabled"] == true)
    {
        return Err(RESTRICTED);
    }
    bindings.retain(|b| b["providerId"] != pid);
    if cfg["defaultSelection"]["providerId"] == pid {
        cfg.as_object_mut()
            .ok_or(FAILED)?
            .remove("defaultSelection");
    }
    Ok(())
}

pub(super) fn remove(lib: &mut Library, pid: &str) -> ResultOf<()> {
    for cfg in lib.assignments["agents"]
        .as_object_mut()
        .ok_or(FAILED)?
        .values_mut()
    {
        disconnect(cfg, pid)?;
    }
    Ok(())
}

pub(super) fn preferred(p: &Value) -> Option<&str> {
    let mut choices = models(p)
        .iter()
        .filter(|m| m["enabled"] == true && m["missingUpstream"] != true);
    choices
        .clone()
        .find(|m| m["recommended"] == true)
        .or_else(|| choices.next())
        .and_then(|m| m["id"].as_str())
}

pub(super) fn edit(lib: &mut Library, agents: &Agents, data: &Value) -> ResultOf<()> {
    let id = text(&data["agentId"], 128)?;
    let h = agents.get(id)?.harness_id;
    let mut cfg = lib.assignments["agents"]
        .get(id)
        .cloned()
        .unwrap_or_else(|| json!({"bindings":[]}));
    let pid = data["providerId"].as_str().unwrap_or_default();
    let action = data["action"].as_str().ok_or(INVALID)?;
    let bindings = cfg["bindings"].as_array().ok_or(FAILED)?;
    let index = bindings.iter().position(|b| b["providerId"] == pid);
    match action {
        "setOfficialDisabled" => {
            cfg["officialDisabled"] = json!(data["disabled"].as_bool().ok_or(INVALID)?);
            if cfg["officialDisabled"] == true && cfg["defaultSelection"]["kind"] == "official" {
                cfg.as_object_mut()
                    .ok_or(FAILED)?
                    .remove("defaultSelection");
            }
        }
        "setDefault" => {
            let target = data.get("target").ok_or(INVALID)?;
            if target.is_null() {
                cfg.as_object_mut()
                    .ok_or(FAILED)?
                    .remove("defaultSelection");
            } else if target["kind"] == "official" {
                fields(target, "kind")?;
                if cfg["officialDisabled"] == true {
                    return Err(RESTRICTED);
                }
                cfg["defaultSelection"] = target.clone();
            } else if target["kind"] == "provider" {
                fields(target, "kind providerId model")?;
                let target_id = provider_id(&target["providerId"])?;
                let p = lib.find(target_id)?;
                let b = bindings
                    .iter()
                    .find(|b| b["providerId"] == target_id)
                    .ok_or(RESTRICTED)?;
                let model = if target["model"].is_null() {
                    None
                } else {
                    let mid = model_id(&target["model"])?;
                    Some(models(p).iter().find(|m| m["id"] == mid).ok_or(MISSING)?)
                };
                if route(h, p, b["convert"] != false, model)["kind"] == "unavailable" {
                    return Err(RESTRICTED);
                }
                cfg["defaultSelection"] = target.clone();
            } else {
                return Err(INVALID);
            }
        }
        "unbind" => {
            index.ok_or(MISSING)?;
            disconnect(&mut cfg, pid)?;
        }
        "bind" | "setConvert" | "updateBinding" => {
            let p = lib.find(pid)?;
            let mut b = if let Some(i) = index {
                bindings[i].clone()
            } else if action == "bind" {
                let mut new = json!({"providerId":pid});
                if let Some(model) = preferred(p) {
                    new["mainModel"] = json!(model);
                }
                new
            } else {
                return Err(MISSING);
            };
            if action == "setConvert" && data.get("convert").is_none() {
                return Err(INVALID);
            }
            if action == "updateBinding"
                && ![
                    "mainModel",
                    "fastModel",
                    "subagentModel",
                    "convert",
                    "terminalEnabled",
                    "contextWindow",
                ]
                .iter()
                .any(|k| data.get(*k).is_some())
            {
                return Err(INVALID);
            }
            // External terminal files require their own encrypted backup and owner.
            if data["terminalEnabled"] == true || b["terminal"]["enabled"] == true {
                return Err(RESTRICTED);
            }
            if let Some(v) = data.get("convert") {
                b["convert"] = v.clone();
            }
            if action == "bind" && route(h, p, b["convert"] != false, None)["kind"] == "unavailable"
            {
                return Err(RESTRICTED);
            }
            for k in ["mainModel", "fastModel", "subagentModel"] {
                if let Some(v) = data.get(k) {
                    b[k] = if k != "mainModel" && (v.is_null() || *v == "") {
                        Value::Null
                    } else {
                        json!(model_id(v)?)
                    };
                }
            }
            if let Some(v) = data.get("contextWindow") {
                if !v.is_null() && !v.as_u64().is_some_and(|n| (1..=100_000_000).contains(&n)) {
                    return Err(INVALID);
                }
                b["contextWindow"] = v.clone();
            }
            if data.get("mainModel").is_some() && cfg["defaultSelection"]["providerId"] == pid {
                cfg["defaultSelection"]["model"] = b["mainModel"].clone();
            }
            if let Some(i) = index {
                cfg["bindings"][i] = b;
            } else {
                cfg["bindings"].as_array_mut().ok_or(FAILED)?.push(b);
            }
        }
        _ => return Err(INVALID),
    }
    // Multiple accounts require an explicit choice, never the first binding.
    if cfg["officialDisabled"] == true
        && cfg["defaultSelection"].is_null()
        && let Some([b]) = cfg["bindings"].as_array().map(Vec::as_slice)
        && b["providerId"]
            .as_str()
            .and_then(|pid| lib.find(pid).ok())
            .is_some_and(|p| {
                p["disabled"] != true
                    && preferred(p).is_some()
                    && route(h, p, b["convert"] != false, None)["kind"] != "unavailable"
            })
    {
        cfg["defaultSelection"] = json!({"kind":"provider","providerId":b["providerId"]});
    }
    lib.assignments["agents"][id] = cfg;
    Ok(())
}

pub(super) fn protected(lib: &Library, pid: &str, id: &str) -> Vec<String> {
    lib.assignments["agents"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(agent, cfg)| {
            let def = &cfg["defaultSelection"];
            ((def["providerId"] == pid && def["model"] == id)
                || cfg["bindings"].as_array().into_iter().flatten().any(|b| {
                    b["providerId"] == pid
                        && ["mainModel", "fastModel", "subagentModel"]
                            .iter()
                            .any(|k| b[*k] == id)
                }))
            .then_some(agent.clone())
        })
        .collect()
}
