use super::*;
use reqwest::Url;
use std::sync::OnceLock;

pub(super) fn endpoint(value: &Value) -> ResultOf<Url> {
    let raw = text(value, 2048)?;
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
        || raw.contains(['?', '#', '\\'])
    {
        return Err(INVALID);
    }
    Ok(url)
}

fn normalize(raw: &Value, protocol: &str) -> ResultOf<String> {
    let url = endpoint(raw)?;
    let mut path = url.path().trim_end_matches('/');
    let lower = path.to_ascii_lowercase();
    if protocol == "gemini" {
        if let Some(i) = lower.rfind("/models/")
            && lower.ends_with("generatecontent")
        {
            path = &path[..i];
        } else if lower.ends_with("/models") {
            path = &path[..path.len() - 7];
        }
    } else {
        for suffix in ["/messages", "/chat/completions", "/responses", "/models"] {
            if lower.ends_with(suffix) {
                path = &path[..path.len() - suffix.len()];
                if protocol == "anthropic" && path.to_ascii_lowercase().ends_with("/v1") {
                    path = &path[..path.len() - 3];
                }
                break;
            }
        }
    }
    Ok(format!(
        "{}{}",
        url.origin().ascii_serialization(),
        path.trim_end_matches('/')
    ))
}

fn endpoints(input: &Value) -> ResultOf<Value> {
    fields(input, "anthropic chat responses gemini")?;
    let mut obj = json!({});
    for protocol in PROTOCOLS {
        if !input[protocol].is_null()
            && !input[protocol]
                .as_str()
                .is_some_and(|s| s.trim().is_empty())
        {
            obj[protocol] = json!(normalize(&input[protocol], protocol)?);
        }
    }
    if obj == json!({}) {
        return Err(INVALID);
    }
    Ok(obj)
}

pub(super) fn hosts(input: &Value) -> Value {
    let mut out = json!({});
    for protocol in PROTOCOLS {
        if let Ok(url) = endpoint(&input[protocol]) {
            let host = url.host_str().unwrap_or_default();
            out[protocol] = json!(match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            });
        }
    }
    out
}

pub(super) fn local(input: &Value) -> bool {
    let configured: Vec<_> = PROTOCOLS
        .into_iter()
        .filter(|k| input[*k].is_string())
        .collect();
    !configured.is_empty()
        && configured.iter().all(|k| {
            endpoint(&input[*k]).is_ok_and(|url| {
                let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
                host == "localhost"
                    || host
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
        })
}

pub(super) fn addresses(input: &Value) -> ResultOf<Vec<String>> {
    let mut out = Vec::new();
    for protocol in PROTOCOLS {
        if !input[protocol].is_null() {
            let url = endpoint(&input[protocol])?;
            out.push(url.as_str().trim_end_matches('/').to_string());
        }
    }
    if out.is_empty() {
        return Err(INVALID);
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub(super) fn key_held(p: &Value, lib: &Library) -> bool {
    let Ok(id) = provider_id(&p["id"]) else {
        return true;
    };
    let Ok(current) = addresses(&p["endpoints"]) else {
        return true;
    };
    let covered = |values: &Value| {
        values.as_array().is_some_and(|old| {
            old.len() <= 64
                && old
                    .iter()
                    .all(|v| v.as_str().is_some_and(|s| !s.is_empty() && s.len() <= 8192))
                && current.iter().all(|x| old.iter().any(|v| v == x.as_str()))
        })
    };
    (lib.key(id).is_some() && !covered(&lib.keys["providerKeyAddresses"][id]))
        || (!p["headerAddresses"].is_null() && !covered(&p["headerAddresses"]))
}

fn select(v: &Value, names: &str) -> Value {
    let mut out = json!({});
    for k in names.split_ascii_whitespace() {
        if let Some(value) = v.get(k) {
            out[k] = value.clone();
        }
    }
    out
}

fn manifest() -> ResultOf<&'static Value> {
    static MANIFEST: OnceLock<ResultOf<Value>> = OnceLock::new();
    MANIFEST
        .get_or_init(|| {
            serde_json::from_str(include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../src/agent-host/providers/presets.json"
            )))
            .map_err(|_| FAILED)
        })
        .as_ref()
        .map_err(|e| *e)
}

pub(super) fn catalog() -> ResultOf<Value> {
    let raw = manifest()?;
    let presets = raw["presets"]
        .as_array()
        .ok_or(FAILED)?
        .iter()
        .map(|p| {
            let mut row = select(
                p,
                "id icon name zhName catalogGroup description zhDescription authKind modelKeywords",
            );
            row["hosts"] = hosts(&p["endpoints"]);
            row["local"] = json!(local(&p["endpoints"]));
            row["routes"] = Value::Array(
                p["routes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|route| {
                        let mut item = select(route, "id name zhName");
                        item["hosts"] = hosts(&route["endpoints"]);
                        item["local"] = json!(local(&route["endpoints"]));
                        item
                    })
                    .collect(),
            );
            row["models"] = Value::Array(
                models(p)
                    .iter()
                    .map(|m| select(m, "id name recommended contextWindow reasoning protocols"))
                    .collect(),
            );
            row
        })
        .collect::<Vec<_>>();
    Ok(json!({"sequence":raw["sequence"],"presets":presets}))
}

fn preset(id: &Value, data: &Value, sequence: Option<u64>) -> ResultOf<(&'static Value, Value)> {
    let id = provider_id(id)?;
    let raw = manifest()?;
    let seq = data["catalogSequence"].as_u64().ok_or(INVALID)?;
    if sequence != Some(seq) || raw["sequence"] != seq {
        return Err(CONFLICT);
    }
    let preset = raw["presets"]
        .as_array()
        .ok_or(FAILED)?
        .iter()
        .find(|p| p["id"] == id)
        .ok_or(CONFLICT)?;
    let target = if let Some(route) = data.get("routeId") {
        let id = provider_id(route)?;
        preset["routes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["id"] == id)
            .ok_or(CONFLICT)?
    } else {
        preset
    };
    Ok((preset, endpoints(&target["endpoints"])?))
}

fn auth(value: &Value) -> ResultOf<&str> {
    value
        .as_str()
        .filter(|s| matches!(*s, "bearer" | "x-api-key" | "none"))
        .ok_or(INVALID)
}

pub(super) fn models(p: &Value) -> &[Value] {
    p["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub(super) fn policy(p: &Value) -> &str {
    if let Some(s) = p["newModels"]
        .as_str()
        .filter(|s| matches!(*s, "series" | "all" | "none"))
    {
        return s;
    }
    let listed = models(p).iter().filter(|m| m["missingUpstream"] != true);
    if listed.clone().count() <= 30 || listed.clone().all(|m| m["enabled"] == true) {
        "all"
    } else {
        "series"
    }
}

fn model(input: &Value, configured: &Value) -> ResultOf<Value> {
    fields(input, "id name contextWindow reasoning enabled protocols")?;
    let id = model_id(&input["id"])?;
    let enabled = input
        .get("enabled")
        .map_or(Ok(true), |v| v.as_bool().ok_or(INVALID))?;
    if !input["contextWindow"].is_null()
        && !input["contextWindow"]
            .as_u64()
            .is_some_and(|n| (1..=9_007_199_254_740_991).contains(&n))
    {
        return Err(INVALID);
    }
    let mut out = json!({"id":id,"enabled":enabled,"price":null,"contextWindow":input["contextWindow"],"userModified":true,"source":"custom"});
    if !input["name"].is_null() && input["name"] != "" {
        out["name"] = json!(label(&input["name"], 128)?);
    }
    if let Some(v) = input.get("reasoning") {
        out["reasoning"] = json!(v.as_bool().ok_or(INVALID)?);
    }
    if !input["protocols"].is_null() {
        let list = input["protocols"]
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= 4)
            .ok_or(INVALID)?;
        let mut items = Vec::new();
        for item in list {
            let protocol = item
                .as_str()
                .filter(|s| PROTOCOLS.contains(s))
                .ok_or(INVALID)?;
            if !configured[protocol].is_string() {
                return Err(RESTRICTED);
            }
            if !items.contains(&protocol) {
                items.push(protocol);
            }
        }
        out["protocols"] = json!(items);
    }
    Ok(out)
}

pub(super) fn create(lib: &mut Library, data: &Value, sequence: Option<u64>) -> ResultOf<String> {
    if lib.providers().len() >= 128 {
        return Err(RESTRICTED);
    }
    let name = label(&data["name"], 128)?;
    let (preset, urls) = if let Some(id) = data.get("presetId") {
        if data.get("endpoints").is_some() {
            return Err(INVALID);
        }
        preset(id, data, sequence)?
    } else {
        if data.get("routeId").is_some() || data.get("catalogSequence").is_some() {
            return Err(INVALID);
        }
        (&Value::Null, endpoints(&data["endpoints"])?)
    };
    let is_local = local(&urls);
    let mut custom = Vec::new();
    let mut seen = HashSet::new();
    if let Some(requested) = data.get("models") {
        for item in requested
            .as_array()
            .filter(|v| v.len() <= MAX_MODELS)
            .ok_or(INVALID)?
        {
            let m = model(item, &urls)?;
            if !seen.insert(model_id(&m["id"])?.to_owned()) {
                return Err(INVALID);
            }
            custom.push(m);
        }
    }
    let mut selected = Vec::new();
    for mut m in models(preset).iter().cloned() {
        let id = model_id(&m["id"])?;
        m["enabled"] = json!(if seen.is_empty() {
            m["recommended"] == true
        } else {
            seen.contains(id)
        });
        m["source"] = json!("preset");
        selected.push(m);
    }
    custom.retain(|m| !selected.iter().any(|old| old["id"] == m["id"]));
    selected.extend(custom);
    if selected.len() > MAX_MODELS {
        return Err(RESTRICTED);
    }
    let key = if data["apiKey"].is_null() {
        None
    } else {
        Some(text(&data["apiKey"], 8192)?)
    };
    if let Some(key) = key
        && key.len() >= 8
        && (name.contains(key)
            || urls.to_string().contains(key)
            || selected.iter().any(|m| {
                ["name", "id"]
                    .iter()
                    .any(|k| m[*k].as_str().is_some_and(|value| value.contains(key)))
            }))
    {
        return Err(INVALID);
    }
    let kind = if is_local {
        "local"
    } else if preset.is_object() {
        "preset"
    } else {
        "custom"
    };
    let auth_kind = match data.get("authKind").or_else(|| preset.get("authKind")) {
        Some(v) => auth(v)?,
        None if is_local && key.is_none() => "none",
        None => "bearer",
    };
    let name_prefix = preset["id"].as_str().unwrap_or("provider");
    // The managed CLI provider names retain only the first 40 characters.
    let mut random = [0u8; 12];
    getrandom::fill(&mut random).map_err(|_| FAILED)?;
    let suffix = random
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let id = format!(
        "{}_{}",
        name_prefix.chars().take(15).collect::<String>(),
        suffix
    );
    provider_id(&json!(id))?;
    if lib.find(&id).is_ok() || lib.key(&id).is_some() {
        return Err(CONFLICT);
    }
    let now = now_ms();
    let mut p = json!({"id":id,"name":name,"icon":preset["icon"].as_str().unwrap_or(kind),"kind":kind,
        "presetId":preset["id"],"routeId":data["routeId"],"followPresetUpdates":preset.is_object(),
        "endpoints":urls,"authKind":auth_kind,"currency":preset["currency"],"headers":{},
        "balanceSpec":null,"quotaSpec":null,"balance":null,"budget":null,"status":{"state":"unknown"},
        "createdAt":now,"updatedAt":now,"models":selected});
    if preset["headers"].is_object() {
        p["headers"] = preset["headers"].clone();
    }
    if !is_local {
        p["balanceSpec"] = preset["balance"].clone();
    }
    if let Some(k) = key {
        lib.set_key(&p, Some(k))?;
    }
    lib.records["providers"]
        .as_array_mut()
        .ok_or(FAILED)?
        .push(p);
    Ok(id)
}

fn update(lib: &mut Library, p: &mut Value, data: &Value, sequence: Option<u64>) -> ResultOf<()> {
    if ![
        "name",
        "disabled",
        "turnedOn",
        "followPresetUpdates",
        "newModels",
        "routeId",
        "endpoints",
        "authKind",
    ]
    .iter()
    .any(|k| data.get(*k).is_some())
    {
        return Err(INVALID);
    }
    if let Some(v) = data.get("name") {
        p["name"] = json!(label(v, 128)?);
    }
    if let Some(v) = data.get("authKind") {
        p["authKind"] = json!(auth(v)?);
    }
    if let Some(v) = data.get("newModels") {
        if !matches!(v.as_str(), Some("series" | "all" | "none")) {
            return Err(INVALID);
        }
        p["newModels"] = v.clone();
    }
    if let Some(v) = data.get("turnedOn")
        && *v != false
    {
        return Err(INVALID);
    }
    for k in ["disabled", "turnedOn", "followPresetUpdates"] {
        if let Some(v) = data.get(k) {
            p[k] = v.clone();
        }
    }
    let policy = data.get("endpointKeyPolicy");
    if (policy.is_some() || data.get("clearAddressBoundConfig").is_some())
        && data.get("endpoints").is_none()
    {
        return Err(INVALID);
    }
    if policy.is_some_and(|v| !matches!(v.as_str(), Some("clear" | "replace")))
        || (data["endpointKeyPolicy"] == "replace") != data["apiKey"].is_string()
        || data.get("apiKey").is_some_and(|v| !v.is_string())
    {
        return Err(INVALID);
    }
    let urls = if let Some(id) = data.get("routeId") {
        if data.get("endpoints").is_some() || p["presetId"].is_null() {
            return Err(INVALID);
        }
        let (_, urls) = preset(&p["presetId"], data, sequence)?;
        p["routeId"] = id.clone();
        p["endpointsModified"] = json!(false);
        Some(urls)
    } else {
        if data.get("catalogSequence").is_some() {
            return Err(INVALID);
        }
        data.get("endpoints").map(endpoints).transpose()?
    };
    if let Some(urls) = urls {
        if urls != p["endpoints"] {
            if data["clearAddressBoundConfig"] == true {
                p["headers"] = json!({});
                p["balanceSpec"] = Value::Null;
                p["quotaSpec"] = Value::Null;
                p.as_object_mut().ok_or(FAILED)?.remove("headerAddresses");
            } else if p["headers"].as_object().is_some_and(|h| !h.is_empty())
                && p["headerAddresses"].is_null()
            {
                p["headerAddresses"] = json!(addresses(&p["endpoints"])?);
            }
            if data.get("routeId").is_none() {
                p["routeId"] = Value::Null;
                p["endpointsModified"] = json!(true);
            }
            p["endpoints"] = urls;
            p["kind"] = json!(if local(&p["endpoints"]) {
                "local"
            } else if p["presetId"].is_null() {
                "custom"
            } else {
                "preset"
            });
        }
        if let Some(v) = policy {
            lib.set_key(
                p,
                if *v == "replace" {
                    Some(text(&data["apiKey"], 8192)?)
                } else {
                    None
                },
            )?;
        }
    }
    if data.get("endpoints").is_some()
        || data.get("routeId").is_some()
        || data.get("authKind").is_some()
    {
        p["status"] = json!({"state":"unknown"});
        p["balance"] = Value::Null;
    }
    Ok(())
}

pub(super) fn edit(lib: &mut Library, data: &Value, sequence: Option<u64>) -> ResultOf<()> {
    let action = data["action"].as_str().ok_or(INVALID)?;
    if action == "createProvider" {
        return create(lib, data, sequence).map(|_| ());
    }
    let pid = provider_id(&data["providerId"])?;
    let mut p = lib.find(pid)?.clone();
    match action {
        "updateProvider" => update(lib, &mut p, data, sequence)?,
        "clearKey" | "setKey" => {
            let key = if action == "setKey" {
                Some(text(&data["apiKey"], 8192)?)
            } else {
                None
            };
            lib.set_key(&p, key)?;
            if key.is_some() && p["authKind"] == "none" {
                p["authKind"] = json!("bearer");
            }
            p["balance"] = Value::Null;
            p["status"] = json!({"state":"unknown"});
        }
        "confirmKey" => {
            if data["expectedHosts"] != hosts(&p["endpoints"]) {
                return Err(CONFLICT);
            }
            if let Some(key) = lib.key(pid).map(str::to_owned) {
                lib.set_key(&p, Some(&key))?;
            }
            if !p["headerAddresses"].is_null() {
                p["headerAddresses"] = json!(addresses(&p["endpoints"])?);
            }
        }
        "removeProvider" => {
            bindings::remove(lib, pid)?;
            lib.set_key(&p, None)?;
            lib.records["providers"]
                .as_array_mut()
                .ok_or(FAILED)?
                .retain(|v| v["id"] != pid);
            return Ok(());
        }
        "removeModel" => {
            let id = model_id(&data["modelId"])?;
            let list = p["models"].as_array_mut().ok_or(FAILED)?;
            let len = list.len();
            list.retain(|m| m["id"] != id);
            if list.len() == len {
                return Err(MISSING);
            }
        }
        "upsertModel" => {
            let mut new = model(&data["model"], &p["endpoints"])?;
            let list = p["models"].as_array_mut().ok_or(FAILED)?;
            if let Some(old) = list.iter_mut().find(|v| v["id"] == new["id"]) {
                for k in [
                    "source",
                    "price",
                    "missingUpstream",
                    "recommended",
                    "reasoningLevels",
                    "makerFacts",
                ] {
                    if let Some(v) = old.get(k) {
                        new[k] = v.clone();
                    }
                }
                *old = new;
            } else {
                if list.len() >= MAX_MODELS {
                    return Err(RESTRICTED);
                }
                list.push(new);
            }
        }
        "toggleModel" | "batchSetModels" => {
            let enabled = data["enabled"].as_bool().ok_or(INVALID)?;
            let ids = if action == "toggleModel" {
                HashSet::from([model_id(&data["modelId"])?])
            } else {
                model_ids(&data["modelIds"])?
            };
            if ids.is_empty() {
                return Err(INVALID);
            }
            let replacement = if data["replaceWithId"].is_null() {
                None
            } else {
                Some(model_id(&data["replaceWithId"])?)
            };
            if ids
                .iter()
                .copied()
                .chain(replacement)
                .any(|id| !models(&p).iter().any(|m| m["id"] == id))
            {
                return Err(MISSING);
            }
            for m in p["models"].as_array_mut().ok_or(FAILED)? {
                let id = m["id"].as_str().ok_or(FAILED)?;
                if ids.contains(id) || Some(id) == replacement {
                    m["enabled"] = json!(Some(id) == replacement || enabled);
                    m["userModified"] = json!(true);
                    m.as_object_mut().ok_or(FAILED)?.remove("isNew");
                }
            }
            p["modelsPicked"] = json!(true);
        }
        _ => return Err("unsupported_op"),
    }
    p["updatedAt"] = json!(now_ms());
    lib.replace(p)
}

fn public_model(m: &Value) -> Option<Value> {
    let id = model_id(&m["id"]).ok()?;
    let mut item = json!({"id":id,"enabled":m["enabled"]==true,"source":match m["source"].as_str(){Some("preset")=>"preset",Some("synced")=>"synced",_=>"custom"},
        "contextWindow":m["contextWindow"].as_u64(),"missingUpstream":m["missingUpstream"]==true,"recommended":m["recommended"]==true});
    if let Ok(s) = label(&m["name"], 128) {
        item["name"] = json!(s);
    }
    if let Some(v) = m["reasoning"].as_bool() {
        item["reasoning"] = json!(v);
    }
    if let Some(protocols) = m["protocols"].as_array() {
        item["protocols"] = json!(
            protocols
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| PROTOCOLS.contains(s))
                .collect::<Vec<_>>()
        );
    }
    Some(item)
}

pub(super) fn project(p: &Value, lib: &Library) -> ResultOf<Value> {
    let pid = provider_id(&p["id"])?;
    let host_map = hosts(&p["endpoints"]);
    let protocols = PROTOCOLS
        .into_iter()
        .filter(|k| host_map[*k].is_string())
        .collect::<Vec<_>>();
    let rows = models(p)
        .iter()
        .take(MAX_MODELS)
        .filter_map(public_model)
        .collect::<Vec<_>>();
    let status = &p["status"];
    let checks = PROTOCOLS
        .into_iter()
        .filter_map(|proto| {
            let probe = &status["protocols"][proto];
            let state = probe["status"]
                .as_str()
                .filter(|s| matches!(*s, "ok" | "error" | "skipped" | "unsupported"))?;
            Some(json!({"protocol":proto,"status":state,"latencyMs":probe["latencyMs"].as_u64()}))
        })
        .collect::<Vec<_>>();
    let balance = &p["balance"];
    let is_local = local(&p["endpoints"]);
    let mut wire = json!({"id":pid,"name":label(&p["name"],128).unwrap_or(pid),
        "kind":if is_local{"local"}else if p["presetId"].is_string(){"preset"}else{"custom"},
        "icon":provider_id(&p["icon"]).ok(),"presetId":provider_id(&p["presetId"]).ok(),"routeId":provider_id(&p["routeId"]).ok(),
        "followPresetUpdates":p["followPresetUpdates"]==true,"newModels":policy(p),"disabled":p["disabled"]==true,"turnedOn":p["turnedOn"]==true,
        "readOnly":false,"isLocal":is_local,"hostLabel":protocols.first().map(|k|&host_map[*k]),"protocolHosts":host_map,
        "protocols":protocols,"authKind":auth(&p["authKind"]).unwrap_or("bearer"),"keyConfigured":lib.key(pid).is_some(),"keyUnconfirmed":key_held(p,lib),
        "hasCustomHeaders":p["headers"].as_object().is_some_and(|h|!h.is_empty()),"hasBalanceSpec":p["balanceSpec"].is_object(),
        "hasQuotaSpec":p["quotaSpec"].is_object() && p["quotaSpec"]["mode"]!="off","balanceError": !is_local && balance["error"].as_str().is_some_and(|s|!s.is_empty()),
        "status":status["state"].as_str().filter(|s|matches!(*s,"connected"|"unreachable"|"auth_error"|"error")).unwrap_or("unknown"),
        "errorKind":status["errorKind"].as_str().filter(|s|matches!(*s,"auth_invalid"|"auth_forbidden"|"region_blocked"|"insufficient_balance"|"rate_limited"|"invalid_address"|"timeout"|"not_running"|"error")),
        "checkedAt":status["checkedAt"].as_u64(),"latencyMs":status["latencyMs"].as_u64(),"protocolStatuses":checks,"balance":null,
        "totalModelCount":rows.len(),"enabledModelCount":rows.iter().filter(|m|m["enabled"]==true && m["missingUpstream"]!=true).count(),
        "newModelCount":models(p).iter().filter(|m|m["isNew"]==true).count(),
        "missingModelCount":rows.iter().filter(|m|m["enabled"]==true && m["missingUpstream"]==true).count(),"models":rows});
    if !is_local
        && let Some(currency) = balance["currency"]
            .as_str()
            .filter(|v| v.len() == 3 && v.bytes().all(|b| b.is_ascii_uppercase()))
    {
        wire["balance"] = json!({"currency":currency,"total":balance["total"].as_f64(),"unlimited":balance["unlimited"]==true,
            "scope":balance["scope"].as_str().filter(|s|matches!(*s,"account"|"key")),"fetchedAt":balance["fetchedAt"].as_u64(),
            "stale":balance["error"].is_string() || balance["stale"]==true});
    }
    Ok(wire)
}
