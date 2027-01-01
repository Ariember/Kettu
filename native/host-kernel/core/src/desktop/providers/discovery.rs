//! Explicit config discovery. Retain opaque ids and fingerprints only. Re-read
//! the original config on confirmation so an endpoint cannot be swapped.
use super::*;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub(super) struct Candidate {
    pub agent_id: String,
    pub opaque: String,
    pub wire: Value,
    fingerprint: [u8; 32],
}

fn directory(info: &agents::RegisteredAgent) -> Option<PathBuf> {
    let (var, suffix) = match info.harness_id {
        "codex" => ("CODEX_HOME", ".codex"),
        "claude-code" => ("CLAUDE_CONFIG_DIR", ".claude"),
        "pi" => ("PI_CODING_AGENT_DIR", ".pi/agent"),
        "opencode" => ("OPENCODE_CONFIG_DIR", ".config/opencode"),
        _ => return None,
    };
    info.config_dir
        .as_ref()
        .map(PathBuf::from)
        .or_else(|| std::env::var_os(var).map(PathBuf::from))
        .or_else(|| std::env::home_dir().map(|p| p.join(suffix)))
        .filter(|p| p.is_absolute())
}

fn entries(info: &agents::RegisteredAgent) -> ResultOf<Vec<Value>> {
    let Some(dir) = directory(info) else {
        return Ok(vec![]);
    };
    let files: &[&str] = match info.harness_id {
        "codex" => &["config.toml"],
        "claude-code" => &["settings.json", "settings.local.json"],
        "opencode" => &["opencode.json"],
        "pi" => &["models.json"],
        _ => return Ok(vec![]),
    };
    let mut rows = Vec::new();
    for &file in files {
        let Some(bytes) = storage::read_safe_bytes(&dir, &[file], storage::MAX_SMALL_JSON_BYTES)
            .map_err(|_| FAILED)?
        else {
            continue;
        };
        if bytes.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let body: Value = if file.ends_with(".toml") {
            toml::from_str(std::str::from_utf8(&bytes).map_err(|_| FAILED)?).map_err(|_| FAILED)?
        } else {
            serde_json::from_slice(&bytes).map_err(|_| FAILED)?
        };
        let mut add = |protocol: &str,
                       base: &Value,
                       model: Option<&str>,
                       key: Option<&str>,
                       auth: &str| {
            let Ok(url) = endpoint(base) else {
                return;
            };
            if matches!(url.host_str(), Some("api.anthropic.com" | "api.openai.com")) {
                return;
            }
            let key = key.map(str::trim).filter(|k| {
                !k.is_empty()
                    && !k.starts_with(['{', '!', '$'])
                    && k.len() <= 8192
                    && !k.chars().any(char::is_control)
            });
            let model =
                model.filter(|m| key.is_none_or(|k| !m.contains(k)) && model_id(&json!(m)).is_ok());
            if rows.len() < 64 {
                rows.push(json!({"file":file,"protocol":protocol,"endpoints":{(protocol):base},"model":model,"apiKey":key,"authKind":if key.is_some(){auth}else{"none"}}));
            }
        };
        match info.harness_id {
            "claude-code" => {
                let env = &body["env"];
                let token = env["ANTHROPIC_AUTH_TOKEN"].as_str();
                add(
                    "anthropic",
                    &env["ANTHROPIC_BASE_URL"],
                    env["ANTHROPIC_MODEL"].as_str(),
                    token.or_else(|| env["ANTHROPIC_API_KEY"].as_str()),
                    if token.is_some() {
                        "bearer"
                    } else {
                        "x-api-key"
                    },
                );
            }
            "codex" => {
                for (id, row) in body["model_providers"].as_object().into_iter().flatten() {
                    if id.starts_with("kettu_") {
                        continue;
                    }
                    let token = row["experimental_bearer_token"].as_str();
                    let key = token.or_else(|| row["http_headers"]["x-api-key"].as_str());
                    let model = body["model"]
                        .as_str()
                        .filter(|_| body["model_provider"] == id.as_str());
                    add(
                        if row["wire_api"] == "chat" {
                            "chat"
                        } else {
                            "responses"
                        },
                        &row["base_url"],
                        model,
                        key,
                        if token.is_some() {
                            "bearer"
                        } else {
                            "x-api-key"
                        },
                    );
                }
            }
            "opencode" | "pi" => {
                let pi = info.harness_id == "pi";
                for (id, row) in body[if pi { "providers" } else { "provider" }]
                    .as_object()
                    .into_iter()
                    .flatten()
                {
                    if id.starts_with("kettu_") {
                        continue;
                    }
                    let proto = match row[if pi { "api" } else { "npm" }].as_str() {
                        Some("anthropic-messages" | "@ai-sdk/anthropic") => "anthropic",
                        Some("openai-responses" | "@ai-sdk/openai") => "responses",
                        _ => "chat",
                    };
                    let options = if pi { row } else { &row["options"] };
                    let model = if pi {
                        row["models"][0]["id"].as_str()
                    } else {
                        row["models"]
                            .as_object()
                            .and_then(|m| m.keys().next())
                            .map(String::as_str)
                    };
                    add(
                        proto,
                        &options[if pi { "baseUrl" } else { "baseURL" }],
                        model,
                        options["apiKey"].as_str(),
                        if proto == "anthropic" {
                            "x-api-key"
                        } else {
                            "bearer"
                        },
                    );
                }
            }
            _ => {}
        }
    }
    Ok(rows)
}

fn fingerprint(row: &Value) -> [u8; 32] {
    Sha256::digest(row.to_string().as_bytes()).into()
}

fn matched<'a>(lib: &'a Library, row: &Value) -> Option<&'a Value> {
    let protocol = row["protocol"].as_str()?;
    let address = endpoint(&row["endpoints"][protocol]).ok()?;
    lib.providers().iter().find(|p| {
        endpoint(&p["endpoints"][protocol]).ok().as_ref() == Some(&address)
            && p["id"].as_str().and_then(|id| lib.key(id)) == row["apiKey"].as_str()
    })
}

pub(super) fn scan(
    agents: &Agents,
    lib: &Library,
    agent: Option<&str>,
) -> ResultOf<Vec<Candidate>> {
    if let Some(id) = agent {
        agents.get(id)?;
    }
    let mut out = Vec::new();
    for id in agents
        .ordered
        .iter()
        .filter(|id| agent.is_none_or(|s| s == id.as_str()))
    {
        let info = agents.get(id)?;
        for row in entries(info)? {
            let protocol = row["protocol"].as_str().ok_or(FAILED)?;
            let host = hosts(&row["endpoints"])[protocol].clone();
            let opaque = token("disc")?;
            let matched = matched(lib, &row);
            let wire = json!({"opaqueId":opaque,"agentId":id,"agentName":info.name,"sourceFileName":row["file"],
                "protocol":protocol,"hostLabel":host,"displayName":host,"isLocal":local(&row["endpoints"]),
                "authKind":row["authKind"],"keyFound":row["apiKey"].is_string(),"model":row["model"],"agentScoped":agent.is_some(),
                "matchedProviderId":matched.map(|p|&p["id"]),"matchedProviderName":matched.and_then(|p|label(&p["name"],128).ok())});
            out.push(Candidate {
                agent_id: id.clone(),
                opaque,
                wire,
                fingerprint: fingerprint(&row),
            });
            if out.len() >= 64 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

pub(super) fn import(
    candidate: &Candidate,
    agents: &Agents,
    lib: &mut Library,
    data: &Value,
) -> ResultOf<()> {
    if (data["action"] == "importAgentDiscovered") != (candidate.wire["agentScoped"] == true) {
        return Err(RESTRICTED);
    }
    let info = agents.get(&candidate.agent_id)?;
    let row = entries(info)?
        .into_iter()
        .find(|r| fingerprint(r) == candidate.fingerprint)
        .ok_or(CONFLICT)?;
    let bind = data["bindAgent"] != false;
    let id = if let Some(p) = matched(lib, &row) {
        if !bind {
            return Err(CONFLICT);
        }
        provider_id(&p["id"])?.to_owned()
    } else {
        let name = data.get("name").unwrap_or(&candidate.wire["displayName"]);
        let models = row["model"]
            .as_str()
            .map(|m| vec![json!({"id":m})])
            .unwrap_or_default();
        records::create(
            lib,
            &json!({"name":name,"endpoints":row["endpoints"],"authKind":row["authKind"],"models":models,"apiKey":row["apiKey"]}),
            None,
        )?
    };
    if bind {
        bindings::edit(
            lib,
            agents,
            &json!({"action":"bind","providerId":id,"agentId":candidate.agent_id}),
        )?;
    }
    Ok(())
}
