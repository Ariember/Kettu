//! Pre-registration validation and post-registration setup for `agentAdd`:
//! per-agent proxy validation/sealing, model source bindings, Codebuddy site
//! and API key files, DeepSeek Harness `.credentials.yaml`, and local protocol
//! bridge availability checks.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;
use std::sync::OnceLock;

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use regex::Regex;
use reqwest::Url;
use serde_json::{Map, Value, json};

use crate::desktop::account::vault::{CredentialCipher, SecretBytes, zero_bytes};
use crate::desktop::agents::catalog::find_harness;
use crate::desktop::bridge_install::{DiskInspection, InstallConfig, inspect_installed_bridge};

use super::super::persist::{REQUEST_FAILED, check_writable_file, write_file_atomic};
use super::super::{has_control_char, is_regular_single_link_file, utf16_len};
use super::providers::{SelectedSource, apply_agent_provider_setup, validate_setup_sources};

const MAX_KEY_CHARS: usize = 4_096;
const MAX_PROXY_URL_CHARS: usize = 4_096;
const MAX_NO_PROXY_CHARS: usize = 4_096;
const MAX_SEALED_ENVELOPE_BYTES: usize = 128 * 1024;
const MAX_CONFIG_FILE_BYTES: u64 = 1024 * 1024;
const CODEBUDDY_SITE_VAR: &str = "CODEBUDDY_INTERNET_ENVIRONMENT";
const CODEBUDDY_KEY_VAR: &str = "CODEBUDDY_API_KEY";
const DSH_KEY_VAR: &str = "DEEPSEEK_API_KEY";

pub(super) struct ValidatedSetup {
    pub(super) sources: Vec<SelectedSource>,
    pub(super) disable_official: bool,
    pub(super) site: Option<&'static str>,
    pub(super) key: Option<SecretBytes>,
}

impl ValidatedSetup {
    pub(super) fn is_empty(&self) -> bool {
        self.sources.is_empty()
            && !self.disable_official
            && self.site.is_none()
            && self.key.is_none()
    }
}

pub(super) enum AgentProxyPatch {
    Follow,
    Direct,
    CustomPlain {
        url: String,
        no_proxy: String,
    },
    CustomSealed {
        sealed_url: String,
        no_proxy: String,
    },
}

pub(super) fn validate_setup(
    profile: &Path,
    harness: &str,
    adding: bool,
    raw_setup: Option<&Value>,
) -> Result<ValidatedSetup, &'static str> {
    let spec = find_harness(harness).ok_or("agent_unavailable")?;
    let key_only = adding && harness == "codebuddy";

    let Some(raw) = raw_setup else {
        if key_only {
            return Err("invalid_request");
        }
        return Ok(ValidatedSetup {
            sources: Vec::new(),
            disable_official: false,
            site: None,
            key: None,
        });
    };

    let obj = raw.as_object().ok_or("invalid_request")?;
    if obj.get("confirmed") != Some(&Value::Bool(true)) {
        return Err("invalid_request");
    }
    if obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "confirmed" | "site" | "key" | "sources" | "disableOfficial"
        )
    }) {
        return Err("invalid_request");
    }

    let site = if key_only {
        let s = obj
            .get("site")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        let canonical = match s {
            "international" => "international",
            "china" => "china",
            _ => return Err("invalid_request"),
        };
        if !obj.contains_key("key") {
            return Err("invalid_request");
        }
        Some(canonical)
    } else if obj.contains_key("site") {
        return Err("invalid_request");
    } else {
        None
    };

    let disable_official = match obj.get("disableOfficial") {
        None => false,
        Some(Value::Bool(true)) if spec.supports_model_providers => true,
        Some(_) => return Err("invalid_request"),
    };

    let key = match obj.get("key") {
        None => None,
        Some(val) => {
            if !adding || (!key_only && !spec.takes_key) || disable_official {
                return Err("invalid_request");
            }
            Some(validate_api_key(val)?)
        }
    };

    let sources = match obj.get("sources") {
        None => Vec::new(),
        Some(val) => {
            if !spec.supports_model_providers {
                return Err("invalid_request");
            }
            validate_setup_sources(profile, harness, val)?
        }
    };

    Ok(ValidatedSetup {
        sources,
        disable_official,
        site,
        key,
    })
}

fn validate_api_key(value: &Value) -> Result<SecretBytes, &'static str> {
    let raw = value.as_str().ok_or("invalid_request")?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || utf16_len(trimmed) > MAX_KEY_CHARS
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("invalid_request");
    }
    Ok(SecretBytes::new(trimmed.as_bytes().to_vec()))
}

pub(super) fn configure_added_agent(
    profile: &Path,
    agent_id: &str,
    harness: &str,
    config_dir: Option<&Path>,
    setup: &ValidatedSetup,
) -> Option<&'static str> {
    if setup.is_empty() {
        return None;
    }

    let needs_bridge = match apply_agent_provider_setup(
        profile,
        agent_id,
        harness,
        &setup.sources,
        setup.disable_official,
    ) {
        Ok(convert) => convert,
        Err(stage) => return Some(stage),
    };

    if let Some(site) = setup.site {
        let Some(dir) = config_dir else {
            return Some("site");
        };
        if write_codebuddy_site(dir, site).is_err() {
            return Some("site");
        }
    }

    if let Some(secret) = &setup.key {
        let Some(dir) = config_dir else {
            return Some("key");
        };
        let Ok(key_str) = secret.as_str() else {
            return Some("key");
        };
        let res = match harness {
            "codebuddy" => write_codebuddy_key(dir, key_str),
            "deepseek" => write_dsh_key(dir, key_str),
            _ => Err(REQUEST_FAILED),
        };
        if res.is_err() {
            return Some("key");
        }
    }

    if needs_bridge {
        let config = InstallConfig::for_local(
            profile,
            env!("CARGO_PKG_VERSION"),
            &Value::Null,
            &Value::Null,
        );
        if !matches!(inspect_installed_bridge(&config), DiskInspection::Ok(_)) {
            return Some("bridge");
        }
    }

    None
}

fn read_json_object_or_empty(path: &Path) -> Result<Map<String, Value>, &'static str> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(_) => return Err(REQUEST_FAILED),
    };
    if !is_regular_single_link_file(&lmeta) || lmeta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let file = File::open(path).map_err(|_| REQUEST_FAILED)?;
    let fmeta = file.metadata().map_err(|_| REQUEST_FAILED)?;
    if !is_regular_single_link_file(&fmeta) || fmeta.len() > MAX_CONFIG_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(65_536) as usize);
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| REQUEST_FAILED)?;
    if bytes.len() as u64 > MAX_CONFIG_FILE_BYTES {
        return Err(REQUEST_FAILED);
    }
    let text = String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text).trim();
    if trimmed.is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_str(trimmed).map_err(|_| REQUEST_FAILED)?;
    val.as_object().cloned().ok_or(REQUEST_FAILED)
}

fn write_codebuddy_env_var(
    config_dir: &Path,
    var_name: &str,
    var_value: &str,
) -> Result<(), &'static str> {
    let file = config_dir.join("settings.json");
    check_writable_file(&file)?;
    let mut root = read_json_object_or_empty(&file)?;
    let mut env = root
        .get("env")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    env.insert(var_name.to_owned(), Value::String(var_value.to_owned()));
    root.insert("env".to_owned(), Value::Object(env));
    let mut text =
        serde_json::to_string_pretty(&Value::Object(root)).map_err(|_| REQUEST_FAILED)?;
    text.push('\n');
    write_file_atomic(&file, text.as_bytes())
}

fn write_codebuddy_site(config_dir: &Path, site: &str) -> Result<(), &'static str> {
    let env_val = match site {
        "international" => "external",
        "china" => "internal",
        _ => return Err("invalid_request"),
    };
    write_codebuddy_env_var(config_dir, CODEBUDDY_SITE_VAR, env_val)
}

fn write_codebuddy_key(config_dir: &Path, key: &str) -> Result<(), &'static str> {
    write_codebuddy_env_var(config_dir, CODEBUDDY_KEY_VAR, key)
}

fn write_dsh_key(config_dir: &Path, key: &str) -> Result<(), &'static str> {
    let file = config_dir.join(".credentials.yaml");
    check_writable_file(&file)?;
    let quoted = serde_json::to_string(key).map_err(|_| REQUEST_FAILED)?;

    let existing = match fs::symlink_metadata(&file) {
        Ok(meta) => {
            if !is_regular_single_link_file(&meta) || meta.len() > MAX_CONFIG_FILE_BYTES {
                return Err(REQUEST_FAILED);
            }
            let f = File::open(&file).map_err(|_| REQUEST_FAILED)?;
            let mut bytes = Vec::with_capacity(meta.len().min(65_536) as usize);
            f.take(MAX_CONFIG_FILE_BYTES + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| REQUEST_FAILED)?;
            if bytes.len() as u64 > MAX_CONFIG_FILE_BYTES {
                return Err(REQUEST_FAILED);
            }
            Some(String::from_utf8(bytes).map_err(|_| REQUEST_FAILED)?)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(REQUEST_FAILED),
    };

    let output = match existing {
        None => format!("version: 1\nrefs:\n  {DSH_KEY_VAR}: {quoted}\n"),
        Some(text) if text.trim().is_empty() => {
            format!("version: 1\nrefs:\n  {DSH_KEY_VAR}: {quoted}\n")
        }
        Some(text) => update_dsh_credentials_yaml(&text, &quoted)?,
    };
    write_file_atomic(&file, output.as_bytes())
}

fn update_dsh_credentials_yaml(text: &str, quoted_key: &str) -> Result<String, &'static str> {
    let mut lines: Vec<String> = text
        .lines()
        .map(|l| l.trim_end_matches('\r').to_owned())
        .collect();
    for line in &lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ')
            && !line.starts_with('\t')
            && (trimmed.starts_with('-') || !trimmed.contains(':'))
        {
            return Err(REQUEST_FAILED);
        }
    }
    let has_version = lines.iter().any(|l| {
        !l.starts_with(' ') && !l.starts_with('\t') && l.trim_start().starts_with("version:")
    });
    if !has_version {
        lines.insert(0, "version: 1".to_owned());
    }

    let refs_idx = lines
        .iter()
        .position(|l| !l.starts_with(' ') && !l.starts_with('\t') && l.starts_with("refs:"));

    if let Some(idx) = refs_idx {
        let rest = lines[idx]["refs:".len()..].trim();
        let entry_line = format!("  {DSH_KEY_VAR}: {quoted_key}");
        if rest.is_empty() {
            let mut end = idx + 1;
            let mut replaced = false;
            while end < lines.len() {
                let line = &lines[end];
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    end += 1;
                    continue;
                }
                if !line.starts_with(' ') && !line.starts_with('\t') {
                    break;
                }
                if let Some(after) = trimmed.strip_prefix(DSH_KEY_VAR)
                    && after.trim_start().starts_with(':')
                {
                    let indent_len = line.len() - line.trim_start().len();
                    let indent = &line[..indent_len];
                    lines[end] = format!("{indent}{DSH_KEY_VAR}: {quoted_key}");
                    replaced = true;
                    break;
                }
                end += 1;
            }
            if !replaced {
                lines.insert(end, entry_line);
            }
        } else if matches!(rest, "{}" | "null" | "~") {
            lines[idx] = "refs:".to_owned();
            lines.insert(idx + 1, entry_line);
        } else {
            return Err(REQUEST_FAILED);
        }
    } else {
        lines.push("refs:".to_owned());
        lines.push(format!("  {DSH_KEY_VAR}: {quoted_key}"));
    }

    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

pub(super) fn parse_agent_proxy_patch(
    raw: &Value,
    agent_id: &str,
    proxy_val: &Value,
    cipher: &dyn CredentialCipher,
) -> Result<AgentProxyPatch, &'static str> {
    let obj = proxy_val.as_object().ok_or("invalid_request")?;
    if obj.contains_key("action") {
        return Err("invalid_request");
    }
    let mode = obj.get("mode").and_then(Value::as_str);
    if mode != Some("custom") {
        if !matches!(mode, Some("follow" | "direct")) {
            return Err("invalid_request");
        }
        if obj.len() != 1 {
            return Err("unexpected_field");
        }
        return Ok(if mode == Some("direct") {
            AgentProxyPatch::Direct
        } else {
            AgentProxyPatch::Follow
        });
    }

    if obj
        .keys()
        .any(|k| !matches!(k.as_str(), "mode" | "url" | "noProxy" | "keepUrl"))
    {
        return Err("unexpected_field");
    }

    let no_proxy = obj
        .get("noProxy")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    if !check_no_proxy(no_proxy) {
        return Err("invalid_request");
    }
    let keep_url = match obj.get("keepUrl") {
        None => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Err("invalid_request"),
    };
    let requested_url = obj
        .get("url")
        .and_then(Value::as_str)
        .ok_or("invalid_request")?;
    let clean_no_proxy = no_proxy.trim().to_owned();

    if keep_url {
        let Some(stored) = raw
            .get("agentNetworks")
            .and_then(Value::as_object)
            .and_then(|m| m.get(agent_id))
            .and_then(Value::as_object)
        else {
            return Err("invalid_request");
        };
        if let Some(sealed_val) = stored.get("sealedUrl") {
            let sealed = sealed_val.as_str().ok_or(REQUEST_FAILED)?;
            let secret = unseal_proxy_url(sealed, cipher)?;
            let url_str = secret.as_str().map_err(|_| REQUEST_FAILED)?;
            let parsed = parse_proxy_url(url_str).ok_or(REQUEST_FAILED)?;
            if !parsed.authenticated || requested_url != parsed.endpoint {
                return Err("invalid_request");
            }
            return Ok(AgentProxyPatch::CustomSealed {
                sealed_url: sealed.to_owned(),
                no_proxy: clean_no_proxy,
            });
        }
        let stored_url = stored
            .get("url")
            .and_then(Value::as_str)
            .ok_or("invalid_request")?;
        let parsed = parse_proxy_url(stored_url).ok_or("invalid_request")?;
        if parsed.authenticated || requested_url != parsed.endpoint {
            return Err("invalid_request");
        }
        return Ok(AgentProxyPatch::CustomPlain {
            url: parsed.normalized_url,
            no_proxy: clean_no_proxy,
        });
    }

    let parsed = parse_proxy_url(requested_url).ok_or("invalid_request")?;
    if parsed.authenticated {
        let sealed_url = seal_proxy_url(&parsed.normalized_url, cipher)?;
        Ok(AgentProxyPatch::CustomSealed {
            sealed_url,
            no_proxy: clean_no_proxy,
        })
    } else {
        Ok(AgentProxyPatch::CustomPlain {
            url: parsed.normalized_url,
            no_proxy: clean_no_proxy,
        })
    }
}

pub(super) fn apply_agent_proxy_patch(
    next_raw: &mut Map<String, Value>,
    agent_id: &str,
    patch: AgentProxyPatch,
) {
    match patch {
        AgentProxyPatch::Follow => {
            if let Some(map) = next_raw
                .get_mut("agentNetworks")
                .and_then(Value::as_object_mut)
            {
                map.remove(agent_id);
                if map.is_empty() {
                    next_raw.remove("agentNetworks");
                }
            }
        }
        AgentProxyPatch::Direct => {
            let map = ensure_object_mut(next_raw, "agentNetworks");
            map.insert(agent_id.to_owned(), json!({ "mode": "direct" }));
        }
        AgentProxyPatch::CustomPlain { url, no_proxy } => {
            let map = ensure_object_mut(next_raw, "agentNetworks");
            map.insert(
                agent_id.to_owned(),
                json!({ "url": url, "noProxy": no_proxy }),
            );
        }
        AgentProxyPatch::CustomSealed {
            sealed_url,
            no_proxy,
        } => {
            let map = ensure_object_mut(next_raw, "agentNetworks");
            map.insert(
                agent_id.to_owned(),
                json!({ "sealedUrl": sealed_url, "noProxy": no_proxy }),
            );
        }
    }
}

/// Projects a stored `agentNetworks[id]` entry into the shape accepted by
/// `agents/cache.rs::sanitize_agent_proxy` without placing decrypted secrets
/// into any serialized JSON value.
pub(super) fn project_network_proxy_for_overview(
    net: &Value,
    cipher: &dyn CredentialCipher,
) -> Option<Value> {
    let obj = net.as_object()?;
    if obj.get("mode").and_then(Value::as_str) == Some("direct") {
        return Some(json!({ "mode": "direct" }));
    }
    let no_proxy = obj.get("noProxy").and_then(Value::as_str)?.trim();
    if let Some(sealed) = obj.get("sealedUrl").and_then(Value::as_str) {
        let secret = unseal_proxy_url(sealed, cipher).ok()?;
        let url_str = secret.as_str().ok()?;
        let parsed = parse_proxy_url(url_str)?;
        if !parsed.authenticated || parsed.endpoint.starts_with("socks") {
            return None;
        }
        let marker_url = parsed.endpoint.replacen("://", "://auth@", 1);
        return Some(json!({
            "mode": "custom",
            "url": marker_url,
            "noProxy": no_proxy,
        }));
    }
    let url = obj.get("url").and_then(Value::as_str)?;
    let parsed = parse_proxy_url(url)?;
    if parsed.authenticated || parsed.endpoint.starts_with("socks://") {
        return None;
    }
    Some(json!({
        "mode": "custom",
        "url": parsed.endpoint,
        "noProxy": no_proxy,
    }))
}

fn ensure_object_mut<'a>(
    parent: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    let entry = parent
        .entry(key.to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().expect("object inserted above")
}

fn ensure_protected(cipher: &dyn CredentialCipher) -> Result<(), &'static str> {
    if cipher.plain_text() || !cipher.available() {
        return Err("operation_restricted");
    }
    Ok(())
}

fn seal_proxy_url(url: &str, cipher: &dyn CredentialCipher) -> Result<String, &'static str> {
    ensure_protected(cipher)?;
    let mut raw_bytes = url.as_bytes().to_vec();
    let encrypted = cipher.encrypt(&raw_bytes);
    zero_bytes(&mut raw_bytes);
    let protected = encrypted?;
    if protected.is_empty() || protected.len() > MAX_SEALED_ENVELOPE_BYTES {
        return Err(REQUEST_FAILED);
    }
    Ok(B64.encode(protected))
}

fn unseal_proxy_url(
    sealed: &str,
    cipher: &dyn CredentialCipher,
) -> Result<SecretBytes, &'static str> {
    if sealed.is_empty() || sealed.len() > MAX_SEALED_ENVELOPE_BYTES * 2 {
        return Err(REQUEST_FAILED);
    }
    let bytes = B64.decode(sealed).map_err(|_| REQUEST_FAILED)?;
    if bytes.is_empty() || bytes.len() > MAX_SEALED_ENVELOPE_BYTES || B64.encode(&bytes) != sealed {
        return Err(REQUEST_FAILED);
    }
    ensure_protected(cipher)?;
    let plain = cipher.decrypt(&bytes).map_err(|_| REQUEST_FAILED)?;
    Ok(SecretBytes::new(plain))
}

fn check_no_proxy(raw: &str) -> bool {
    if utf16_len(raw) > MAX_NO_PROXY_CHARS || has_control_char(raw) {
        return false;
    }
    static NO_PROXY_RE: OnceLock<Regex> = OnceLock::new();
    let re = NO_PROXY_RE.get_or_init(|| {
        Regex::new(r"^[\p{L}\p{M}\p{N}*._,\[\]: /%-]*$").expect("valid no_proxy regex")
    });
    re.is_match(raw)
}

struct ParsedProxyUrl {
    normalized_url: String,
    endpoint: String,
    authenticated: bool,
}

fn parse_proxy_url(raw: &str) -> Option<ParsedProxyUrl> {
    if utf16_len(raw) > MAX_PROXY_URL_CHARS || has_control_char(raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
        || trimmed.contains(['?', '#', '\\'])
    {
        return None;
    }
    let (scheme_raw, rest) = trimmed.split_once("://")?;
    if scheme_raw.is_empty()
        || !scheme_raw.as_bytes()[0].is_ascii_alphabetic()
        || !scheme_raw.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return None;
    }
    let scheme = scheme_raw.to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "http" | "https" | "socks" | "socks4" | "socks5"
    ) {
        return None;
    }
    let authority = rest.strip_suffix('/').unwrap_or(rest);
    if authority.is_empty() || authority.contains('/') {
        return None;
    }

    let parsed = Url::parse(trimmed).ok()?;
    let host = parsed.host_str().filter(|h| !h.is_empty())?;
    if parsed.query().is_some()
        || parsed.fragment().is_some()
        || !(parsed.path().is_empty() || parsed.path() == "/")
    {
        return None;
    }
    if parsed.port() == Some(0) {
        return None;
    }
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let explicit_port = if let Some(after) = host_port.strip_prefix('[') {
        after.split_once("]:").map(|(_, p)| p)
    } else {
        host_port.rsplit_once(':').map(|(_, p)| p)
    };
    if let Some(p) = explicit_port
        && (p.is_empty()
            || !p.bytes().all(|b| b.is_ascii_digit())
            || p.parse::<u16>().ok() == Some(0))
    {
        return None;
    }

    let authenticated = !parsed.username().is_empty() || parsed.password().is_some();
    if authenticated && matches!(scheme.as_str(), "socks" | "socks4" | "socks5") {
        return None;
    }

    let default_port = match scheme.as_str() {
        "http" => Some(80u16),
        "https" => Some(443u16),
        _ => None,
    };
    let port_opt = parsed.port().filter(|p| default_port != Some(*p));
    let endpoint = match port_opt {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    };
    let normalized_url = trimmed.strip_suffix('/').unwrap_or(trimmed).to_owned();
    Some(ParsedProxyUrl {
        normalized_url,
        endpoint,
        authenticated,
    })
}
