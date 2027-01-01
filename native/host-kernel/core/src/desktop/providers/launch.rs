//! Route identity is persisted separately from the CLI model name. The private
//! Codex config travels only over the supervised app-server's stdin.
use super::*;

const PREFIX: &str = "kettu-provider:";

pub struct Launch {
    pub selection: Value,
    config: Value,
    conversion: Option<bridge::Route>,
}

impl Launch {
    pub(crate) fn opencode_model(&self, raw: &str) -> ResultOf<String> {
        let model = self.config["model"].as_str().ok_or(RESTRICTED)?;
        if self.selection["model"] != raw || !model.ends_with(&format!("/{raw}")) {
            return Err(RESTRICTED);
        }
        Ok(model.to_owned())
    }

    pub(crate) fn opencode_config(&self) -> ResultOf<String> {
        if !self.config["provider"].is_object() {
            return Err(RESTRICTED);
        }
        let mut config = match std::env::var("OPENCODE_CONFIG_CONTENT") {
            Ok(raw) if !raw.trim().is_empty() => {
                serde_json::from_str::<Value>(&raw).map_err(|_| RESTRICTED)?
            }
            Err(std::env::VarError::NotUnicode(_)) => return Err(RESTRICTED),
            _ => json!({}),
        };
        if !config.is_object() {
            return Err(RESTRICTED);
        }
        if config["provider"].is_null() {
            config["provider"] = json!({});
        }
        let providers = config["provider"].as_object_mut().ok_or(RESTRICTED)?;
        providers.extend(
            self.config["provider"]
                .as_object()
                .ok_or(RESTRICTED)?
                .clone(),
        );
        config["model"] = self.config["model"].clone();
        let encoded = config.to_string();
        if encoded.encode_utf16().count() > 32700 {
            return Err(RESTRICTED);
        }
        Ok(encoded)
    }

    pub(crate) fn configure(&self, params: &mut Value) -> ResultOf<Option<bridge::Lease>> {
        let name = self.config["model_provider"].as_str().ok_or(FAILED)?;
        params["modelProvider"] = json!(name);
        let target = params["config"].as_object_mut().ok_or(FAILED)?;
        target.extend(self.config.as_object().ok_or(FAILED)?.clone());
        self.conversion
            .as_ref()
            .map(|route| route.acquire(&mut target["model_providers"][name]))
            .transpose()
    }
}

pub(crate) fn encode(provider: &Value) -> ResultOf<String> {
    let id = provider_id(&provider["providerId"])?;
    let model = model_id(&provider["model"])?;
    if !provider["protocol"].is_null()
        && !matches!(
            provider["protocol"].as_str(),
            Some("responses" | "anthropic" | "chat")
        )
    {
        return Err("needs_host");
    }
    Ok(format!("{PREFIX}{id}/{model}"))
}

fn usable(agent: &str, lib: &Library, p: &Value, b: &Value, m: &Value) -> bool {
    p["disabled"] != true
        && m["enabled"] == true
        && m["missingUpstream"] != true
        && (p["authKind"] == "none" || p["id"].as_str().is_some_and(|id| lib.key(id).is_some()))
        && !key_held(p, lib)
        && bindings::route(agent, p, b["convert"] != false, Some(m))["kind"] != "unavailable"
}

#[derive(Default)]
pub(crate) struct Choices(Option<Library>);
impl Choices {
    pub(crate) fn append(&mut self, profile: &Path, agent: &str, row: &mut Value) -> ResultOf<()> {
        if self.0.is_none() {
            self.0 = Some(Library::load(profile)?);
        }
        let lib = self.0.as_ref().ok_or(FAILED)?;
        let cfg = &lib.assignments["agents"][agent];
        let def = &cfg["defaultSelection"];
        let mut added = Vec::new();
        let mut selection = None;
        let mut valid_binding = false;
        for b in cfg["bindings"].as_array().into_iter().flatten() {
            let id = provider_id(&b["providerId"])?;
            let Ok(p) = lib.find(id) else {
                continue;
            };
            valid_binding = true;
            if !matches!(agent, "codex" | "opencode") {
                continue;
            }
            let source = label(&p["name"], 128).unwrap_or(id);
            for m in models(p) {
                let Ok(model) = model_id(&m["id"]) else {
                    continue;
                };
                if !usable(agent, lib, p, b, m) {
                    continue;
                }
                let encoded = format!("{PREFIX}{id}/{model}");
                if def["providerId"] == id
                    && def["model"]
                        .as_str()
                        .or_else(|| b["mainModel"].as_str())
                        .or_else(|| bindings::preferred(p))
                        == Some(model)
                {
                    selection = Some(encoded.clone());
                }
                added.push(
                    json!({"id":encoded,"name":label(&m["name"],128).unwrap_or(model),
                "origin":{"source":source,"upstream":model}}),
                );
            }
        }
        if !valid_binding {
            return Err("needs_host");
        }
        if def["kind"] == "provider" && selection.is_none() {
            // Keep an unavailable custom default from silently switching accounts.
            row["state"] = json!("unavailable");
            row["model"] = Value::Null;
        }
        if cfg["officialDisabled"] == true {
            row["models"] = json!([]);
            row.as_object_mut()
                .ok_or(FAILED)?
                .remove("customModelStart");
            row["model"] = Value::Null;
            if added.is_empty() {
                row["state"] = json!("unavailable");
            }
            if selection.is_none() && def["kind"] != "provider" {
                selection = added
                    .first()
                    .and_then(|v| v["id"].as_str())
                    .map(str::to_owned);
            }
        }
        if let Some(value) = selection {
            row["model"] = json!(value);
        }
        row["models"].as_array_mut().ok_or(FAILED)?.extend(added);
        Ok(())
    }
}

/// A bare model is never sent to an account the user disabled. Encoded
/// selections are resolved from the current binding, including on resume.
pub fn resolve_launch(
    profile: &Path,
    agent: &str,
    model: Option<&str>,
) -> ResultOf<Option<Launch>> {
    let Some(encoded) = model.and_then(|s| s.strip_prefix(PREFIX)) else {
        return Ok(None);
    };
    if !matches!(agent, "codex" | "opencode") {
        return Err("needs_host");
    }
    let (id, model) = encoded.split_once('/').ok_or(INVALID)?;
    let lib = Library::load(profile)?;
    let p = lib.find(id)?;
    let b = lib.assignments["agents"][agent]["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["providerId"] == id)
        .ok_or(RESTRICTED)?;
    let m = models(p).iter().find(|m| m["id"] == model).ok_or(MISSING)?;
    model_id(&m["id"])?;
    if !usable(agent, &lib, p, b, m) {
        return Err(RESTRICTED);
    }
    let route = bindings::route(agent, p, b["convert"] != false, Some(m));
    let protocol = route["upstreamProtocol"]
        .as_str()
        .or_else(|| route["protocol"].as_str())
        .ok_or(RESTRICTED)?;
    let address = endpoint(&p["endpoints"][protocol])?;
    let key = lib.key(id);
    network::headers(p, key, protocol)?;
    let name = format!("kettu_{}", id.chars().take(40).collect::<String>());
    let window = b["contextWindow"]
        .as_u64()
        .or_else(|| m["contextWindow"].as_u64())
        .filter(|n| (1..=100_000_000).contains(n));
    if agent == "opencode" {
        let npm = match protocol {
            "anthropic" => "@ai-sdk/anthropic",
            "responses" => "@ai-sdk/openai",
            "chat" => "@ai-sdk/openai-compatible",
            _ => return Err(RESTRICTED),
        };
        let mut base = address.as_str().trim_end_matches('/').to_string();
        if protocol == "anthropic"
            && !base.rsplit('/').next().is_some_and(|s| {
                s.starts_with('v') && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            })
        {
            base.push_str("/v1");
        }
        let mut options = json!({"baseURL":base});
        let mut headers = p["headers"].as_object().cloned().unwrap_or_default();
        if let Some(key) = key.filter(|_| p["authKind"] != "none") {
            options["apiKey"] = json!(key);
            if protocol == "anthropic"
                && p["authKind"] == "bearer"
                && !headers
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case("authorization"))
            {
                headers.insert("Authorization".into(), json!(format!("Bearer {key}")));
            }
            if protocol != "anthropic"
                && p["authKind"] == "x-api-key"
                && !headers.keys().any(|k| k.eq_ignore_ascii_case("x-api-key"))
            {
                headers.insert("x-api-key".into(), json!(key));
            }
        } else {
            // Do not let an SDK use the user's official API key as a default.
            options["apiKey"] = json!("no-auth");
        }
        if !headers.is_empty() {
            options["headers"] = Value::Object(headers);
        }
        let mut item = json!({"name":label(&m["name"],128).unwrap_or(model)});
        if let Some(size) = window {
            item["limit"] = json!({"context":size});
        }
        let config = json!({"model":format!("{name}/{model}"),"provider":{(name):{
            "npm":npm,"name":label(&p["name"],128).unwrap_or(id),"options":options,"models":{(model):item}}}});
        // OpenCode resolves these references before launching a provider.
        let serialized = config.to_string().to_ascii_lowercase();
        if serialized.contains("{env:") || serialized.contains("{file:") {
            return Err(RESTRICTED);
        }
        return Ok(Some(Launch {
            selection: json!({"providerId":id,"model":model,"protocol":protocol}),
            config,
            conversion: None,
        }));
    }
    let mut entry = json!({"wire_api":"responses","name":label(&p["name"],128).unwrap_or(id),
        "base_url":address.as_str().trim_end_matches('/'),"requires_openai_auth":false});
    let mut hdr = p["headers"].as_object().cloned().unwrap_or_default();
    if let Some(key) = key {
        if p["authKind"] == "bearer" {
            entry["experimental_bearer_token"] = json!(key);
        } else if p["authKind"] == "x-api-key"
            && !hdr.keys().any(|k| k.eq_ignore_ascii_case("x-api-key"))
        {
            hdr.insert("x-api-key".into(), json!(key));
        }
    }
    if !hdr.is_empty() {
        entry["http_headers"] = Value::Object(hdr);
    }
    let conversion = if route["kind"] == "convert" {
        entry = json!({"wire_api":"responses","name":label(&p["name"],128).unwrap_or(id),"requires_openai_auth":false});
        Some(bridge::Route::new(profile, protocol, p, key)?)
    } else {
        None
    };
    let mut config = json!({"model_provider":name,"model":model,"service_tier":"default","model_providers":{(name):entry}});
    if let Some(window) = window {
        config["model_context_window"] = json!(window);
    }
    Ok(Some(Launch {
        selection: json!({"providerId":id,"model":model,"protocol":"responses"}),
        config,
        conversion,
    }))
}
