//! Per-process configuration. Provider secrets stay out of argv and persistent settings.
use super::*;
use std::{io::Write, process::Command};

#[derive(Default)]
pub(crate) struct ProcessConfig {
    pub args: Vec<String>,
    file: Option<tempfile::NamedTempFile>,
    bridge: Option<bridge::Lease>,
}

impl ProcessConfig {
    fn private_file(&mut self, suffix: &str, content: &str) -> ResultOf<String> {
        let mut file = tempfile::Builder::new()
            .prefix("oinas-provider-")
            .suffix(suffix)
            .tempfile()
            .map_err(|_| FAILED)?;
        file.write_all(content.as_bytes()).map_err(|_| FAILED)?;
        file.flush().map_err(|_| FAILED)?;
        let path = file.path().to_str().ok_or(FAILED)?.to_owned();
        self.file = Some(file);
        Ok(path)
    }
}

const PI_EXTENSION: &str = r#"const raw = process.env.KETTU_PI_PROVIDER
delete process.env.KETTU_PI_PROVIDER
const provider = JSON.parse(raw)
export default function register(pi) {
  const { providerKey, ...config } = provider
  pi.registerProvider(providerKey, config)
}
"#;

fn split_gemini(address: &str) -> (&str, &str) {
    if let Some((base, version)) = address.rsplit_once('/')
        && version.starts_with('v')
        && version.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
    {
        (base, version)
    } else {
        (address, "v1beta")
    }
}

impl Launch {
    pub(crate) fn pi_key(&self) -> ResultOf<&str> {
        if agents::catalog::harness_of(self.config["agent"].as_str().ok_or(RESTRICTED)?) != "pi" {
            return Err(RESTRICTED);
        }
        self.config["providerKey"].as_str().ok_or(RESTRICTED)
    }

    pub(crate) fn configure_process(
        &self,
        agent: &str,
        model: Option<&str>,
        cmd: &mut Command,
    ) -> ResultOf<ProcessConfig> {
        let mut prepared = ProcessConfig::default();
        let harness = agents::catalog::harness_of(agent);
        let model = model
            .filter(|v| self.selection["model"] == *v)
            .ok_or("invalid_model")?;
        if harness == "codex" && self.config["model_provider"].is_string() {
            // App-server receives the provider over stdin with thread/start or resume.
            return Ok(prepared);
        }
        if self.config["agent"] != agent {
            return Err(RESTRICTED);
        }
        let proto = self.selection["protocol"].as_str().ok_or(RESTRICTED)?;
        let mut converted = json!({});
        let (address, token, mut headers, auth) = if let Some(route) = &self.conversion {
            prepared.bridge = Some(route.acquire(&mut converted)?);
            let url = converted["base_url"].as_str().ok_or(FAILED)?;
            (
                if proto == "gemini" {
                    url.trim_end_matches("/v1")
                } else {
                    url
                },
                converted["experimental_bearer_token"].as_str(),
                serde_json::Map::new(),
                "bearer",
            )
        } else {
            (
                self.config["baseUrl"].as_str().ok_or(FAILED)?,
                self.config["apiKey"].as_str(),
                self.config["headers"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default(),
                self.config["authKind"].as_str().ok_or(RESTRICTED)?,
            )
        };
        let key = token.unwrap_or("local-no-key");
        let mut add_header = |name: &str, value: String| {
            if !headers.keys().any(|k| k.eq_ignore_ascii_case(name)) {
                headers.insert(name.to_owned(), json!(value));
            }
        };
        match harness {
            "claude-code" => {
                if proto != "anthropic" {
                    return Err("unsupported_provider_protocol");
                }
                for name in [
                    "CLAUDE_CODE_OAUTH_TOKEN",
                    "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
                    "CLAUDE_CODE_USE_BEDROCK",
                    "CLAUDE_CODE_USE_VERTEX",
                    "CLAUDE_CODE_USE_FOUNDRY",
                    "ANTHROPIC_CUSTOM_HEADERS",
                    "ANTHROPIC_AUTH_TOKEN",
                    "ANTHROPIC_API_KEY",
                ] {
                    cmd.env_remove(name);
                }
                let base = if self.conversion.is_some() {
                    address.trim_end_matches("/v1")
                } else {
                    address
                };
                cmd.env("ANTHROPIC_BASE_URL", base)
                    .env("ANTHROPIC_MODEL", model)
                    .env(
                        if auth == "bearer" {
                            "ANTHROPIC_AUTH_TOKEN"
                        } else {
                            "ANTHROPIC_API_KEY"
                        },
                        key,
                    );
                if !headers.is_empty() {
                    let lines = headers
                        .iter()
                        .map(|(name, value)| {
                            Ok(format!("{name}: {}", value.as_str().ok_or(RESTRICTED)?))
                        })
                        .collect::<ResultOf<Vec<_>>>()?;
                    cmd.env("ANTHROPIC_CUSTOM_HEADERS", lines.join("\n"));
                }
            }
            "pi" => {
                let api = match proto {
                    "chat" => "openai-completions",
                    "responses" => "openai-responses",
                    "anthropic" => "anthropic-messages",
                    _ => return Err("unsupported_provider_protocol"),
                };
                if auth == "bearer" && proto == "anthropic" {
                    add_header("Authorization", format!("Bearer {key}"));
                } else if auth == "x-api-key" && proto != "anthropic" {
                    add_header("x-api-key", key.to_owned());
                }
                let context = self.config["contextWindow"].as_u64().unwrap_or(128_000);
                let max = self.config["maxTokens"]
                    .as_u64()
                    .unwrap_or(8192)
                    .min(context);
                let input = if self.config["image"] == true {
                    json!(["text", "image"])
                } else {
                    json!(["text"])
                };
                let payload = json!({
                    "providerKey":self.pi_key()?, "name":self.config["name"],
                    "baseUrl":address, "apiKey":key, "api":api, "headers":headers,
                    "models":[{"id":model,"name":self.config["modelName"],"input":input,
                        "reasoning":self.config["reasoning"],"contextWindow":context,"maxTokens":max,
                        "cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0}}]
                }).to_string();
                if payload.encode_utf16().count() > 32700 {
                    return Err("provider_config_too_large");
                }
                let extension = prepared.private_file(".mjs", PI_EXTENSION)?;
                prepared.args.extend(["-e".to_owned(), extension]);
                cmd.env("KETTU_PI_PROVIDER", payload);
            }
            "antigravity" | "gemini" => {
                if model.contains(',') || model.starts_with('-') {
                    return Err("invalid_model");
                }
                let profile = Path::new(self.config["profile"].as_str().ok_or(FAILED)?);
                let id = provider_id(&self.selection["providerId"])?;
                let user = format!("agent-{agent}");
                let provider = format!("provider-{id}");
                let parts = ["provider-homes", &user, &provider];
                // Use a separate, stable session store per instance and provider.
                // The official account's sign-in files are never copied or linked.
                if harness == "gemini" {
                    storage::write_compact_json_atomic(
                        profile, &[parts[0], parts[1], parts[2], ".gemini", "settings.json"],
                        &json!({"security":{"auth":{"selectedType":"gateway"},"folderTrust":{"enabled":true}},
                            "advanced":{"ignoreLocalEnv":true},"model":{"name":model}}),
                    ).map_err(|_| FAILED)?;
                } else {
                    storage::write_compact_json_atomic(
                        profile,
                        &[parts[0], parts[1], parts[2], "owner.json"],
                        &json!({"agent":agent,"provider":id}),
                    )
                    .map_err(|_| FAILED)?;
                }
                let home = storage::resolve_safe_path(profile, &parts, true)
                    .map_err(|_| RESTRICTED)?
                    .ok_or(FAILED)?;
                if harness == "gemini" {
                    let (base, version) = split_gemini(address);
                    let mut pairs = Vec::new();
                    for (name, value) in &headers {
                        let value = value
                            .as_str()
                            .filter(|s| !s.contains(','))
                            .ok_or(RESTRICTED)?;
                        pairs.push(format!("{name}: {value}"));
                    }
                    cmd.env("GEMINI_CLI_HOME", &home)
                        .env("GOOGLE_GEMINI_BASE_URL", base)
                        .env("GOOGLE_GENAI_API_VERSION", version)
                        .env("GEMINI_API_KEY", token.unwrap_or(""))
                        .env("GEMINI_MODEL", model)
                        .env("GEMINI_CLI_CUSTOM_HEADERS", pairs.join(", "))
                        .env_remove("GOOGLE_API_KEY")
                        .env_remove("GOOGLE_GENAI_USE_VERTEXAI");
                    prepared
                        .args
                        .extend(["--model".to_owned(), model.to_owned()]);
                } else {
                    let (base, wire) = match proto {
                        "gemini" => (split_gemini(address).0, "genai"),
                        "chat" => (address.strip_suffix("/v1").ok_or(RESTRICTED)?, "openai"),
                        _ => return Err("unsupported_provider_protocol"),
                    };
                    let mut bearer = "";
                    if let Some(token) = token {
                        if proto == "gemini" {
                            add_header("x-goog-api-key", token.to_owned());
                        } else if auth == "x-api-key" {
                            add_header("x-api-key", token.to_owned());
                        } else {
                            bearer = token;
                        }
                    }
                    cmd.env("AGY_LLM_GATEWAY_URL", base)
                        .env("AGY_LLM_GATEWAY_WIRE_PROTOCOL", wire)
                        .env("AGY_LLM_GATEWAY_MODELS", model)
                        .env("AGY_LLM_GATEWAY_API_KEY", bearer)
                        .env(
                            "AGY_LLM_GATEWAY_HEADERS",
                            Value::Object(headers).to_string(),
                        )
                        .env("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1");
                    for tier in ["PRO", "FLASH", "FLASH_LITE"] {
                        cmd.env(format!("AGY_LLM_GATEWAY_TIER_{tier}"), model);
                    }
                    for setting in [
                        "EXTRA_MODELS",
                        "PROXY_URL",
                        "CA_CERT",
                        "CLIENT_CERT",
                        "CLIENT_KEY",
                    ] {
                        cmd.env(format!("AGY_LLM_GATEWAY_{setting}"), "");
                    }
                    prepared.args.extend([
                        "--gemini-dir".to_owned(),
                        home.to_str().ok_or(FAILED)?.to_owned(),
                    ]);
                }
            }
            "goose" => {
                cmd.env("GOOSE_MODEL", model);
                match proto {
                    "chat" | "responses" => {
                        let url = endpoint(&json!(address))?;
                        let path = url.path().trim_matches('/');
                        let tail = if proto == "chat" {
                            "chat/completions"
                        } else {
                            "responses"
                        };
                        let mut custom = Vec::new();
                        for (name, raw) in &headers {
                            let value = raw
                                .as_str()
                                .filter(|s| !s.contains(','))
                                .ok_or(RESTRICTED)?;
                            custom.push(format!("{name}={value}"));
                        }
                        cmd.env("GOOSE_PROVIDER", "openai")
                            .env("OPENAI_HOST", url.origin().ascii_serialization())
                            .env(
                                "OPENAI_BASE_PATH",
                                format!("{path}/{tail}").trim_start_matches('/'),
                            )
                            .env("OPENAI_API_KEY", key)
                            .env("OPENAI_CUSTOM_HEADERS", custom.join(","));
                    }
                    "anthropic" => {
                        cmd.env("GOOSE_PROVIDER", "anthropic")
                            .env("ANTHROPIC_HOST", address)
                            .env("ANTHROPIC_API_KEY", key);
                    }
                    "gemini" => {
                        cmd.env("GOOSE_PROVIDER", "google")
                            .env("GOOGLE_HOST", split_gemini(address).0)
                            .env("GOOGLE_API_KEY", key);
                    }
                    _ => return Err("unsupported_provider_protocol"),
                }
            }
            "fast-agent" => {
                let (section, variable, target) = match proto {
                    "chat" => ("generic", "GENERIC_API_KEY", format!("generic.{model}")),
                    "responses" => ("openai", "OPENAI_API_KEY", format!("responses.{model}")),
                    "anthropic" => {
                        let max = self.config["maxTokens"].as_u64().unwrap_or(8192);
                        (
                            "anthropic",
                            "ANTHROPIC_API_KEY",
                            format!("anthropic.{model}?max_tokens={max}"),
                        )
                    }
                    _ => return Err("unsupported_provider_protocol"),
                };
                // A private YAML document takes precedence over project settings.
                let mut config = json!({"default_model":target, (section):{"base_url":address}});
                if proto == "responses" {
                    config[section]["transport"] = json!("sse");
                }
                if !headers.is_empty() {
                    config[section]["default_headers"] = Value::Object(headers);
                }
                let path = prepared.private_file(".yaml", &config.to_string())?;
                prepared.args.extend(["--config-path".to_owned(), path]);
                cmd.env("FAST_AGENT_MODEL", target).env(variable, key);
            }
            "codewhale" => {
                let name = if proto == "anthropic" {
                    "anthropic"
                } else {
                    "kettu"
                };
                let mut config = format!(
                    "provider = \"{name}\"\n[providers.{name}]\nbase_url = {}\napi_key_env = \"KETTU_PROVIDER_KEY\"\nmodel = {}\n",
                    json!(address),
                    json!(model),
                );
                if name == "kettu" {
                    config.push_str("kind = \"openai-compatible\"\n");
                    if proto == "responses" {
                        config.push_str("wire = \"responses\"\n");
                    }
                }
                if !headers.is_empty() {
                    config.push_str(&format!("[providers.{name}.http_headers]\n"));
                    for (name, value) in headers {
                        config.push_str(&format!("{} = {value}\n", json!(name)));
                    }
                }
                let path = prepared.private_file(".toml", &config)?;
                cmd.env("CODEWHALE_CONFIG_PATH", path)
                    .env("KETTU_PROVIDER_KEY", key);
            }
            "poolside" => {
                cmd.env("POOLSIDE_STANDALONE_BASE_URL", address)
                    .env("POOLSIDE_API_KEY", key)
                    .env("POOLSIDE_STANDALONE_MODEL", model);
                if let Some(window) = self.config["contextWindow"].as_u64() {
                    cmd.env("POOLSIDE_STANDALONE_CONTEXT_LENGTH", window.to_string());
                }
            }
            "dirac" => {
                cmd.env("DIRAC_PROVIDER", "openai")
                    .env("DIRAC_MODEL", model)
                    .env("DIRAC_API_KEY", key)
                    .env("DIRAC_BASE_URL", address);
            }
            "sigit" => {
                cmd.env("OPENAI_BASE_URL", address)
                    .env("OPENAI_API_KEY", key)
                    .env("SIGIT_MODEL", model);
            }
            "glm" => {
                cmd.env("Z_AI_API_KEY", key)
                    .env("ACP_GLM_BASE_URL", address)
                    .env("ACP_GLM_MODEL", model)
                    .env("ACP_GLM_AVAILABLE_MODELS", model);
            }
            "deepagents" => {
                let name = if proto == "anthropic" {
                    "ANTHROPIC"
                } else {
                    "OPENAI"
                };
                cmd.env(format!("{name}_API_KEY"), key)
                    .env(format!("{name}_BASE_URL"), address);
                prepared.args.extend([
                    "--model".to_owned(),
                    format!("{}:{model}", name.to_lowercase()),
                ]);
            }
            _ => return Err("unsupported_provider_agent"),
        }
        Ok(prepared)
    }
}
