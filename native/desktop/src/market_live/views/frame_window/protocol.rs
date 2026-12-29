//! Pure protocol validation and policy checks for the isolated custom plugin HTML frame window.

use serde_json::{Value, json};

pub(crate) const BRIDGE_TOKEN_LEN: usize = 64;
pub(crate) const MAX_DOCUMENT_BYTES: usize = crate::servo_protocol::MAX_DOCUMENT;
pub(crate) const MAX_PLUGIN_MESSAGE_BYTES: usize = 1024 * 1024 - 4096;
pub(crate) const MAX_WEB_MESSAGE_BYTES: usize = 1024 * 1024 + 8192;
pub(crate) const MAX_LOG_CHARS: usize = 1_000;

pub(crate) const SHELL_VIRTUAL_URL: &str = crate::servo_protocol::Shell::Plugin.url();

pub(crate) const ERR_REQUEST_FAILED: &str = "request_failed";
pub(crate) const ERR_OPERATION_RESTRICTED: &str = "operation_restricted";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FrameWindowEvent {
    Live,
    Height(u16),
    Say { json: String, clicked: bool },
    Log { text: String },
    Reload,
    Stopped { reason: String },
    Closed,
    Error(&'static str),
}

pub(crate) fn is_valid_bridge_token(token: &str) -> bool {
    token.len() == BRIDGE_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(crate) fn validate_open_inputs(document: &str, bridge_token: &str) -> Result<(), &'static str> {
    if !is_valid_bridge_token(bridge_token) {
        return Err(ERR_REQUEST_FAILED);
    }
    if document.trim().is_empty()
        || document.len() > MAX_DOCUMENT_BYTES
        || document.as_bytes().contains(&0)
    {
        return Err(ERR_REQUEST_FAILED);
    }
    Ok(())
}

pub(crate) fn is_allowed_top_level_source(source: &str) -> bool {
    source == SHELL_VIRTUAL_URL
}

/// Validates a top-level bridge envelope from the trusted parent shell.
pub(crate) fn parse_frame_web_message(
    message_source: &str,
    current_source: &str,
    raw_message: &str,
    expected_token: &str,
) -> Result<FrameWindowEvent, &'static str> {
    if !is_allowed_top_level_source(message_source) || !is_allowed_top_level_source(current_source)
    {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    if !is_valid_bridge_token(expected_token) {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    if raw_message.is_empty() || raw_message.len() > MAX_WEB_MESSAGE_BYTES {
        return Err(ERR_REQUEST_FAILED);
    }

    let parsed: Value = serde_json::from_str(raw_message).map_err(|_| ERR_REQUEST_FAILED)?;
    let Some(envelope) = parsed.as_object() else {
        return Err(ERR_REQUEST_FAILED);
    };
    if envelope.len() != 2 {
        return Err(ERR_REQUEST_FAILED);
    }

    let Some(token) = envelope.get("token").and_then(Value::as_str) else {
        return Err(ERR_OPERATION_RESTRICTED);
    };
    if !is_valid_bridge_token(token)
        || !constant_time_eq(token.as_bytes(), expected_token.as_bytes())
    {
        return Err(ERR_OPERATION_RESTRICTED);
    }

    let Some(data) = envelope.get("data").and_then(Value::as_object) else {
        return Err(ERR_REQUEST_FAILED);
    };
    let Some(kind) = data.get("t").and_then(Value::as_str) else {
        return Err(ERR_REQUEST_FAILED);
    };

    match kind {
        "live" => Ok(FrameWindowEvent::Live),
        "height" => {
            let height = data
                .get("px")
                .and_then(Value::as_u64)
                .filter(|height| (80..=1200).contains(height))
                .ok_or(ERR_REQUEST_FAILED)?;
            Ok(FrameWindowEvent::Height(height as u16))
        }
        "reload" => Ok(FrameWindowEvent::Reload),
        "closed" => Ok(FrameWindowEvent::Closed),
        "message" => {
            let Some(json_str) = data.get("json").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            if json_str.len() > MAX_PLUGIN_MESSAGE_BYTES {
                return Err(ERR_REQUEST_FAILED);
            }
            if serde_json::from_str::<Value>(json_str).is_err() {
                return Err(ERR_REQUEST_FAILED);
            }
            let clicked = data
                .get("clicked")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(FrameWindowEvent::Say {
                json: json_str.to_owned(),
                clicked,
            })
        }
        "log" => {
            let Some(text) = data.get("text").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let clean: String = text.chars().take(MAX_LOG_CHARS).collect();
            Ok(FrameWindowEvent::Log { text: clean })
        }
        "stopped" => {
            let Some(why) = data.get("why").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let reason = match why {
                "failed" | "hung" | "flood" | "focus" | "left" => why.to_owned(),
                _ => "failed".to_owned(),
            };
            Ok(FrameWindowEvent::Stopped { reason })
        }
        _ => Err(ERR_REQUEST_FAILED),
    }
}

/// Encodes an authenticated host-to-shell message.
pub(crate) fn encode_host_tell(bridge_token: &str, data: &Value) -> Result<String, &'static str> {
    if !is_valid_bridge_token(bridge_token) {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    let serialized = serde_json::to_string(&json!({
        "token": bridge_token,
        "data": data,
    }))
    .map_err(|_| ERR_REQUEST_FAILED)?;
    if serialized.len() > MAX_WEB_MESSAGE_BYTES || serialized.as_bytes().contains(&0) {
        return Err(ERR_REQUEST_FAILED);
    }
    Ok(serialized)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn allows_virtual_shell_navigation_and_large_documents() {
        assert!(is_allowed_top_level_source(SHELL_VIRTUAL_URL));
        assert!(!is_allowed_top_level_source("about:blank"));
        assert!(!is_allowed_top_level_source(
            "https://kettu-plugin.invalid/other"
        ));
        assert!(!is_allowed_top_level_source("https://evil.example/shell"));

        let large_doc = format!(
            "<!doctype html><html><body>{}</body></html>",
            "a".repeat(4 * 1024 * 1024)
        );
        assert!(validate_open_inputs(&large_doc, TOKEN).is_ok());
    }

    #[test]
    fn bounds_frame_height_from_virtual_shell() {
        let parse = |value: Value| {
            let msg = json!({ "token": TOKEN, "data": { "t": "height", "px": value } }).to_string();
            parse_frame_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &msg, TOKEN)
        };
        assert_eq!(parse(json!(80)), Ok(FrameWindowEvent::Height(80)));
        assert_eq!(parse(json!(1200)), Ok(FrameWindowEvent::Height(1200)));
        for invalid in [json!(79), json!(1201), json!(200.5), json!("200")] {
            assert_eq!(parse(invalid), Err(ERR_REQUEST_FAILED));
        }
    }

    #[test]
    fn parses_reload_event_from_virtual_shell_origin() {
        let msg = json!({ "token": TOKEN, "data": { "t": "reload" } }).to_string();
        assert_eq!(
            parse_frame_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &msg, TOKEN),
            Ok(FrameWindowEvent::Reload)
        );
    }
}
