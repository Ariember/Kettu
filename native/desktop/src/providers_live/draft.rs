//! Pure draft validation, safe endpoint host parsing, and payload helpers for live providers.
//! Keeps all validation free of network calls, filesystem access, and secret persistence.
use serde_json::{Map, Value, json};

use super::{AuthKind, Protocol};

const MAX_NAME_CHARS: usize = 128;
const MAX_MODEL_ID_CHARS: usize = 256;
const MAX_URL_CHARS: usize = 2048;
const MAX_KEY_BYTES: usize = 8192;
const MAX_MODELS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndpointKeyPolicy {
    Keep,
    Clear,
    Replace,
}

impl EndpointKeyPolicy {
    pub(crate) fn as_wire(self) -> Option<&'static str> {
        match self {
            Self::Keep => None,
            Self::Clear => Some("clear"),
            Self::Replace => Some("replace"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProtocolFlags {
    pub(crate) anthropic: bool,
    pub(crate) chat: bool,
    pub(crate) responses: bool,
    pub(crate) gemini: bool,
}

impl ProtocolFlags {
    pub(crate) fn from_protocols(list: &[Protocol]) -> Self {
        let mut flags = Self::default();
        for &proto in list {
            flags.set(proto, true);
        }
        flags
    }

    pub(crate) fn get(self, protocol: Protocol) -> bool {
        match protocol {
            Protocol::Anthropic => self.anthropic,
            Protocol::Chat => self.chat,
            Protocol::Responses => self.responses,
            Protocol::Gemini => self.gemini,
        }
    }

    pub(crate) fn set(&mut self, protocol: Protocol, value: bool) {
        match protocol {
            Protocol::Anthropic => self.anthropic = value,
            Protocol::Chat => self.chat = value,
            Protocol::Responses => self.responses = value,
            Protocol::Gemini => self.gemini = value,
        }
    }

    pub(crate) fn toggle(&mut self, protocol: Protocol) {
        let next = !self.get(protocol);
        self.set(protocol, next);
    }

    pub(crate) fn selected(self) -> Vec<Protocol> {
        Protocol::ALL.into_iter().filter(|&p| self.get(p)).collect()
    }

    pub(crate) fn any(self) -> bool {
        self.anthropic || self.chat || self.responses || self.gemini
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelInput {
    pub(crate) id: String,
    pub(crate) name: Option<String>,
    pub(crate) context_window: Option<u64>,
    pub(crate) reasoning: Option<bool>,
    pub(crate) enabled: bool,
    pub(crate) protocols: Vec<Protocol>,
}

impl ModelInput {
    pub(crate) fn to_wire(&self) -> Value {
        let mut map = Map::new();
        map.insert("id".to_owned(), Value::String(self.id.clone()));
        if let Some(name) = &self.name {
            map.insert("name".to_owned(), Value::String(name.clone()));
        }
        map.insert(
            "contextWindow".to_owned(),
            self.context_window.map_or(Value::Null, |v| json!(v)),
        );
        if let Some(reasoning) = self.reasoning {
            map.insert("reasoning".to_owned(), Value::Bool(reasoning));
        }
        map.insert("enabled".to_owned(), Value::Bool(self.enabled));
        if !self.protocols.is_empty() {
            map.insert("protocols".to_owned(), json!(self.protocols));
        }
        Value::Object(map)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CreateProviderMutation {
    pub(crate) preset: Option<(u64, String, Option<String>)>,
    pub(crate) name: String,
    pub(crate) endpoints: Vec<(Protocol, String)>,
    pub(crate) destinations: Vec<String>,
    pub(crate) is_local: bool,
    pub(crate) auth_kind: AuthKind,
    pub(crate) models: Vec<ModelInput>,
    pub(crate) has_api_key: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateProviderMutation {
    pub(crate) provider_id: String,
    pub(crate) name: Option<String>,
    pub(crate) endpoints: Option<Vec<(Protocol, String)>>,
    pub(crate) destinations: Vec<String>,
    pub(crate) is_local: Option<bool>,
    pub(crate) auth_kind: Option<AuthKind>,
    pub(crate) endpoint_key_policy: Option<EndpointKeyPolicy>,
    pub(crate) clear_address_bound_config: bool,
    pub(crate) had_stored_key: bool,
    pub(crate) had_custom_headers: bool,
    pub(crate) had_balance_spec: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpsertModelMutation {
    pub(crate) provider_id: String,
    pub(crate) is_edit: bool,
    pub(crate) model: ModelInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DraftError {
    NameRequired,
    NameTooLong,
    NameInvalid,
    EndpointRequired,
    EndpointInvalid(Protocol),
    EndpointCredentialsForbidden(Protocol),
    EndpointQueryOrHashForbidden(Protocol),
    ApiKeyRequired,
    ApiKeyTooLarge,
    ApiKeyInvalid,
    ModelIdRequired,
    ModelIdInvalid,
    ModelDuplicate,
    ModelNameTooLong,
    ModelContextInvalid,
    ModelProtocolUnsupported,
    NoChanges,
}

impl DraftError {
    pub(crate) fn message(self, zh: bool) -> String {
        match self {
            Self::NameRequired => if zh {
                "请填写服务商名称。"
            } else {
                "Enter a provider name."
            }
            .to_owned(),
            Self::NameTooLong => if zh {
                "服务商名称不能超过 128 个字符。"
            } else {
                "Provider name must be 128 characters or fewer."
            }
            .to_owned(),
            Self::NameInvalid => if zh {
                "服务商名称不能包含控制字符。"
            } else {
                "Provider name must not contain control characters."
            }
            .to_owned(),
            Self::EndpointRequired => if zh {
                "请至少启用并填写一个协议的 HTTP(S) 接口地址。"
            } else {
                "Enable and enter at least one HTTP(S) protocol endpoint URL."
            }
            .to_owned(),
            Self::EndpointInvalid(proto) => {
                if zh {
                    format!(
                        "{} 接口地址无效，请输入合法的 http:// 或 https:// 地址。",
                        proto.label()
                    )
                } else {
                    format!(
                        "{} endpoint URL is invalid. Enter a valid http:// or https:// URL.",
                        proto.label()
                    )
                }
            }
            Self::EndpointCredentialsForbidden(proto) => {
                if zh {
                    format!(
                        "{} 接口地址中不允许内嵌用户名或密码，请使用下方的单向掩码密钥输入框。",
                        proto.label()
                    )
                } else {
                    format!(
                        "{} endpoint URL must not embed credentials. Use the masked API key input instead.",
                        proto.label()
                    )
                }
            }
            Self::EndpointQueryOrHashForbidden(proto) => {
                if zh {
                    format!(
                        "{} 接口地址不允许包含查询参数（?）或片段（#），请仅填写基础路径。",
                        proto.label()
                    )
                } else {
                    format!(
                        "{} endpoint URL must not contain query parameters (?) or fragments (#).",
                        proto.label()
                    )
                }
            }
            Self::ApiKeyRequired => if zh {
                "请输入 API 密钥，或切换为清除旧密钥 / 无密钥模式。"
            } else {
                "Enter an API key, or choose to clear the stored key instead."
            }
            .to_owned(),
            Self::ApiKeyTooLarge => if zh {
                "API 密钥长度超过 8 KiB 上限。"
            } else {
                "API key exceeds the 8 KiB size limit."
            }
            .to_owned(),
            Self::ApiKeyInvalid => if zh {
                "API 密钥不能包含换行或控制字符。"
            } else {
                "API key must not contain line breaks or control characters."
            }
            .to_owned(),
            Self::ModelIdRequired => if zh {
                "请填写模型 ID。"
            } else {
                "Enter a model ID."
            }
            .to_owned(),
            Self::ModelIdInvalid => if zh {
                "模型 ID 不能包含空白或控制字符，且不能超过 256 个字符。"
            } else {
                "Model ID must be 256 characters or fewer with no whitespace or control characters."
            }
            .to_owned(),
            Self::ModelDuplicate => if zh {
                "初始模型列表中包含重复的模型 ID。"
            } else {
                "Initial model list contains duplicate model IDs."
            }
            .to_owned(),
            Self::ModelNameTooLong => if zh {
                "模型显示名称不能超过 128 个字符，且不能包含控制字符。"
            } else {
                "Model display name must be 128 characters or fewer with no control characters."
            }
            .to_owned(),
            Self::ModelContextInvalid => if zh {
                "上下文长度必须为正整数（例如 128000），或留空。"
            } else {
                "Context window must be a positive integer (e.g. 128000) or left blank."
            }
            .to_owned(),
            Self::ModelProtocolUnsupported => if zh {
                "所选模型协议必须属于当前服务商已配置的协议。"
            } else {
                "Selected model protocols must belong to this provider’s configured protocols."
            }
            .to_owned(),
            Self::NoChanges => if zh {
                "当前没有需要保存的改动。"
            } else {
                "No changes to save."
            }
            .to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedEndpoint {
    pub(crate) url: String,
    pub(crate) host_label: String,
    pub(crate) is_local: bool,
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

pub(crate) fn is_loopback_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    let bare = lower
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&lower);
    if bare == "localhost"
        || bare == "::1"
        || bare == "0:0:0:0:0:0:0:1"
        || bare.ends_with(".localhost")
    {
        return true;
    }
    let parts: Vec<&str> = bare.split('.').collect();
    if parts.len() == 4 && parts[0] == "127" {
        return parts.iter().all(|seg| seg.parse::<u8>().is_ok());
    }
    false
}

pub(crate) fn parse_endpoint_url(
    protocol: Protocol,
    raw: &str,
) -> Result<ParsedEndpoint, DraftError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_CHARS || has_control(trimmed) {
        return Err(DraftError::EndpointInvalid(protocol));
    }
    if trimmed.contains('?') || trimmed.contains('#') {
        return Err(DraftError::EndpointQueryOrHashForbidden(protocol));
    }
    let rest = if let Some(r) = trimmed.strip_prefix("https://") {
        r
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        r
    } else if trimmed.len() >= 8 && trimmed.as_bytes()[..8].eq_ignore_ascii_case(b"https://") {
        &trimmed[8..]
    } else if trimmed.len() >= 7 && trimmed.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
        &trimmed[7..]
    } else {
        return Err(DraftError::EndpointInvalid(protocol));
    };

    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() || authority.chars().any(char::is_whitespace) {
        return Err(DraftError::EndpointInvalid(protocol));
    }
    if authority.contains('@') {
        return Err(DraftError::EndpointCredentialsForbidden(protocol));
    }

    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close_idx) = after_open.find(']') else {
            return Err(DraftError::EndpointInvalid(protocol));
        };
        let ipv6 = &after_open[..close_idx];
        if ipv6.is_empty()
            || !ipv6
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err(DraftError::EndpointInvalid(protocol));
        }
        let remainder = &after_open[close_idx + 1..];
        let port = if remainder.is_empty() {
            None
        } else if let Some(p) = remainder.strip_prefix(':') {
            let parsed = p
                .parse::<u16>()
                .ok()
                .filter(|&v| v > 0)
                .ok_or(DraftError::EndpointInvalid(protocol))?;
            Some(parsed)
        } else {
            return Err(DraftError::EndpointInvalid(protocol));
        };
        (format!("[{}]", ipv6.to_ascii_lowercase()), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return Err(DraftError::EndpointInvalid(protocol));
        }
        let parsed = p
            .parse::<u16>()
            .ok()
            .filter(|&v| v > 0)
            .ok_or(DraftError::EndpointInvalid(protocol))?;
        (h.to_ascii_lowercase(), Some(parsed))
    } else {
        (authority.to_ascii_lowercase(), None)
    };

    if host.is_empty()
        || (!host.starts_with('[')
            && !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')))
    {
        return Err(DraftError::EndpointInvalid(protocol));
    }

    let host_label = match port {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let is_local = is_loopback_host(&host);
    Ok(ParsedEndpoint {
        url: trimmed.to_owned(),
        host_label,
        is_local,
    })
}

pub(crate) fn validate_provider_name(raw: &str) -> Result<String, DraftError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DraftError::NameRequired);
    }
    if trimmed.chars().count() > MAX_NAME_CHARS {
        return Err(DraftError::NameTooLong);
    }
    if has_control(trimmed) {
        return Err(DraftError::NameInvalid);
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn validate_api_key(raw: &str, required: bool) -> Result<Option<String>, DraftError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return if required {
            Err(DraftError::ApiKeyRequired)
        } else {
            Ok(None)
        };
    }
    if trimmed.len() > MAX_KEY_BYTES {
        return Err(DraftError::ApiKeyTooLarge);
    }
    if has_control(trimmed) {
        return Err(DraftError::ApiKeyInvalid);
    }
    Ok(Some(trimmed.to_owned()))
}

pub(crate) fn parse_initial_models(raw: &str) -> Result<Vec<ModelInput>, DraftError> {
    let mut out = Vec::new();
    for part in raw.split([',', '，', '\n']) {
        let id = part.trim();
        if id.is_empty() {
            continue;
        }
        if id.chars().count() > MAX_MODEL_ID_CHARS
            || id.chars().any(char::is_whitespace)
            || has_control(id)
        {
            return Err(DraftError::ModelIdInvalid);
        }
        if out.iter().any(|m: &ModelInput| m.id == id) {
            return Err(DraftError::ModelDuplicate);
        }
        if out.len() >= MAX_MODELS {
            return Err(DraftError::ModelIdInvalid);
        }
        out.push(ModelInput {
            id: id.to_owned(),
            name: None,
            context_window: None,
            reasoning: None,
            enabled: true,
            protocols: Vec::new(),
        });
    }
    Ok(out)
}

pub(crate) struct ModelDraftInput<'a> {
    pub(crate) raw_id: &'a str,
    pub(crate) raw_name: &'a str,
    pub(crate) raw_context: &'a str,
    pub(crate) reasoning: bool,
    pub(crate) enabled: bool,
    pub(crate) selected_protocols: Vec<Protocol>,
    pub(crate) provider_protocols: &'a [Protocol],
}

pub(crate) fn validate_model_draft(input: ModelDraftInput<'_>) -> Result<ModelInput, DraftError> {
    let id = input.raw_id.trim();
    if id.is_empty() {
        return Err(DraftError::ModelIdRequired);
    }
    if id.chars().count() > MAX_MODEL_ID_CHARS
        || id.chars().any(char::is_whitespace)
        || has_control(id)
    {
        return Err(DraftError::ModelIdInvalid);
    }

    let name_trimmed = input.raw_name.trim();
    let name = if name_trimmed.is_empty() || name_trimmed == id {
        None
    } else if name_trimmed.chars().count() > MAX_NAME_CHARS || has_control(name_trimmed) {
        return Err(DraftError::ModelNameTooLong);
    } else {
        Some(name_trimmed.to_owned())
    };

    let ctx_trimmed = input.raw_context.trim();
    let context_window = if ctx_trimmed.is_empty() {
        None
    } else {
        let parsed = ctx_trimmed
            .parse::<u64>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or(DraftError::ModelContextInvalid)?;
        Some(parsed)
    };

    if input
        .selected_protocols
        .iter()
        .any(|p| !input.provider_protocols.contains(p))
    {
        return Err(DraftError::ModelProtocolUnsupported);
    }

    Ok(ModelInput {
        id: id.to_owned(),
        name,
        context_window,
        reasoning: Some(input.reasoning),
        enabled: input.enabled,
        protocols: input.selected_protocols,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValidatedEndpoints {
    pub(crate) endpoints: Vec<(Protocol, String)>,
    pub(crate) destinations: Vec<String>,
    pub(crate) is_local: bool,
}

pub(crate) fn validate_endpoints_draft(
    flags: ProtocolFlags,
    raw_urls: [(Protocol, &str); 4],
) -> Result<ValidatedEndpoints, DraftError> {
    let mut endpoints = Vec::new();
    let mut destinations = Vec::new();
    let mut is_local = true;

    for (proto, raw) in raw_urls {
        if !flags.get(proto) {
            continue;
        }
        let parsed = parse_endpoint_url(proto, raw)?;
        is_local &= parsed.is_local;
        if !destinations.contains(&parsed.host_label) {
            destinations.push(parsed.host_label);
        }
        endpoints.push((proto, parsed.url));
    }

    if endpoints.is_empty() {
        return Err(DraftError::EndpointRequired);
    }
    Ok(ValidatedEndpoints {
        endpoints,
        destinations,
        is_local,
    })
}

pub(crate) fn endpoints_to_wire(endpoints: &[(Protocol, String)]) -> Value {
    let mut map = Map::new();
    for (proto, url) in endpoints {
        map.insert(proto.wire_key().to_owned(), Value::String(url.clone()));
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_parser_extracts_safe_host_and_rejects_credentials() {
        let remote = parse_endpoint_url(
            Protocol::Anthropic,
            "https://API.Relay.Example:8443/v1/anthropic",
        )
        .unwrap();
        assert_eq!(remote.host_label, "api.relay.example:8443");
        assert!(!remote.is_local);

        assert_eq!(
            parse_endpoint_url(
                Protocol::Anthropic,
                "https://api.relay.example/v1?api_key=secret"
            ),
            Err(DraftError::EndpointQueryOrHashForbidden(
                Protocol::Anthropic
            ))
        );
        assert_eq!(
            parse_endpoint_url(Protocol::Chat, "https://api.relay.example/v1#token=1"),
            Err(DraftError::EndpointQueryOrHashForbidden(Protocol::Chat))
        );

        let local_v4 = parse_endpoint_url(Protocol::Chat, "http://127.0.0.1:11434/v1").unwrap();
        assert_eq!(local_v4.host_label, "127.0.0.1:11434");
        assert!(local_v4.is_local);

        let local_v6 = parse_endpoint_url(Protocol::Responses, "http://[::1]:8080/v1").unwrap();
        assert_eq!(local_v6.host_label, "[::1]:8080");
        assert!(local_v6.is_local);

        assert_eq!(
            parse_endpoint_url(Protocol::Chat, "https://user:pass@evil.example/v1"),
            Err(DraftError::EndpointCredentialsForbidden(Protocol::Chat))
        );
        assert_eq!(
            parse_endpoint_url(Protocol::Gemini, "ftp://gemini.example/v1"),
            Err(DraftError::EndpointInvalid(Protocol::Gemini))
        );
        assert_eq!(
            parse_endpoint_url(Protocol::Chat, "https://example.com:99999/v1"),
            Err(DraftError::EndpointInvalid(Protocol::Chat))
        );
        assert_eq!(
            parse_endpoint_url(Protocol::Chat, "中文端点地址测试"),
            Err(DraftError::EndpointInvalid(Protocol::Chat))
        );
    }

    #[test]
    fn initial_models_and_key_validation_enforce_boundaries() {
        let models = parse_initial_models("claude-sonnet-4-5, gpt-5\nqwen3:32b").unwrap();
        assert_eq!(models.len(), 3);
        assert_eq!(
            parse_initial_models("dup-1, dup-1"),
            Err(DraftError::ModelDuplicate)
        );
        assert_eq!(
            parse_initial_models("bad model"),
            Err(DraftError::ModelIdInvalid)
        );

        assert_eq!(validate_api_key("   ", false), Ok(None));
        assert_eq!(
            validate_api_key("   ", true),
            Err(DraftError::ApiKeyRequired)
        );
        assert_eq!(
            validate_api_key("sk-bad\nkey", true),
            Err(DraftError::ApiKeyInvalid)
        );
    }
}
