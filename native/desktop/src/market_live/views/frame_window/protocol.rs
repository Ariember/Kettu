//! Pure protocol validation and policy checks for the isolated custom plugin HTML frame window.
//!
//! Kept platform-independent so every security boundary can be unit-tested on all targets
//! without requiring a Win32 message loop or WebView2 runtime.

#![cfg_attr(not(windows), allow(dead_code))]

use serde_json::{Value, json};

pub(crate) const BRIDGE_TOKEN_LEN: usize = 64;
/// Matches `PLUGIN_FRAME_WINDOW_MAX_BYTES` (12 MiB) so 8 MiB raw plugin HTML fits after JSON
/// escaping and streams via `WebResourceRequested` without hitting `NavigateToString`'s ~2 MiB cap.
pub(crate) const MAX_DOCUMENT_BYTES: usize = 12 * 1024 * 1024;
pub(crate) const MAX_PLUGIN_MESSAGE_BYTES: usize = 1024 * 1024 - 4096;
pub(crate) const MAX_WEB_MESSAGE_BYTES: usize = 1024 * 1024 + 8192;
pub(crate) const MAX_LOG_CHARS: usize = 1_000;

/// Fixed RFC 2606 virtual URL served strictly from memory via `WebResourceRequested` `IStream`.
pub(crate) const SHELL_VIRTUAL_URL: &str = "https://kettu-plugin.invalid/shell";

pub(crate) const ERR_REQUEST_FAILED: &str = "request_failed";
pub(crate) const ERR_OPERATION_RESTRICTED: &str = "operation_restricted";
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const ERR_AGENT_UNAVAILABLE: &str = "agent_unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum WebResourceKind {
    Document,
    Stylesheet,
    Script,
    Image,
    Font,
    Media,
    TextTrack,
    Fetch,
    XmlHttpRequest,
    BlockedNetwork,
    Other,
}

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

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_shell_virtual_document_request(uri: &str, kind: WebResourceKind) -> bool {
    kind == WebResourceKind::Document && uri.eq_ignore_ascii_case(SHELL_VIRTUAL_URL)
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_allowed_initial_top_navigation(
    uri: &str,
    initial_pending: bool,
    is_user_initiated: bool,
    is_redirected: bool,
) -> bool {
    if !initial_pending || is_user_initiated || is_redirected {
        return false;
    }
    uri.eq_ignore_ascii_case(SHELL_VIRTUAL_URL)
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_allowed_subframe_navigation(uri: &str, is_redirected: bool) -> bool {
    if is_redirected {
        return false;
    }
    uri.eq_ignore_ascii_case("about:srcdoc") || uri.eq_ignore_ascii_case("about:blank")
}

/// Aligns the WebView2 resource firewall with upstream `PLUGIN_FRAME_CSP` and `mayGenUiRequest`:
/// allows only the virtual shell document and offline same-page `data:`/`blob:` subresources while
/// hard-blocking all external network, `file:`, and active network-transport contexts.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_allowed_web_resource(uri: &str, kind: WebResourceKind) -> bool {
    match kind {
        WebResourceKind::Document => {
            uri.eq_ignore_ascii_case(SHELL_VIRTUAL_URL)
                || uri.eq_ignore_ascii_case("about:blank")
                || uri.eq_ignore_ascii_case("about:srcdoc")
        }
        WebResourceKind::Stylesheet => {
            has_ascii_prefix_ignore_case(uri, "data:") || has_ascii_prefix_ignore_case(uri, "blob:")
        }
        WebResourceKind::Script => has_ascii_prefix_ignore_case(uri, "data:"),
        WebResourceKind::Image => {
            has_ascii_prefix_ignore_case(uri, "data:image/")
                || has_ascii_prefix_ignore_case(uri, "blob:")
        }
        WebResourceKind::Font => has_ascii_prefix_ignore_case(uri, "data:"),
        WebResourceKind::Media | WebResourceKind::TextTrack | WebResourceKind::Other => {
            has_ascii_prefix_ignore_case(uri, "data:") || has_ascii_prefix_ignore_case(uri, "blob:")
        }
        WebResourceKind::Fetch
        | WebResourceKind::XmlHttpRequest
        | WebResourceKind::BlockedNetwork => false,
    }
}

/// Validates a top-level `WebMessageReceived` envelope from the trusted parent shell.
pub(crate) fn parse_frame_web_message(
    message_source: &str,
    webview_source: &str,
    raw_message: &str,
    expected_token: &str,
) -> Result<FrameWindowEvent, &'static str> {
    if !is_allowed_top_level_source(message_source) || !is_allowed_top_level_source(webview_source)
    {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    parse_envelope(raw_message, expected_token)
}

#[cfg(any(not(windows), test))]
pub(super) fn parse_webkit_message(
    message_source: &str,
    webview_source: &str,
    raw_message: &str,
    expected_token: &str,
) -> Result<FrameWindowEvent, &'static str> {
    if message_source != "about:blank" || webview_source != "about:blank" {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    parse_envelope(raw_message, expected_token)
}

fn parse_envelope(
    raw_message: &str,
    expected_token: &str,
) -> Result<FrameWindowEvent, &'static str> {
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

/// Encodes an authenticated host-to-shell message for `PostWebMessageAsJson`.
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

fn has_ascii_prefix_ignore_case(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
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

        assert!(is_shell_virtual_document_request(
            SHELL_VIRTUAL_URL,
            WebResourceKind::Document
        ));
        assert!(!is_shell_virtual_document_request(
            SHELL_VIRTUAL_URL,
            WebResourceKind::Script
        ));
        assert!(!is_shell_virtual_document_request(
            "https://kettu-plugin.invalid/other",
            WebResourceKind::Document
        ));

        assert!(is_allowed_initial_top_navigation(
            SHELL_VIRTUAL_URL,
            true,
            false,
            false
        ));
        assert!(!is_allowed_initial_top_navigation(
            SHELL_VIRTUAL_URL,
            false,
            false,
            false
        ));
        assert!(!is_allowed_initial_top_navigation(
            SHELL_VIRTUAL_URL,
            true,
            true,
            false
        ));
        assert!(!is_allowed_initial_top_navigation(
            SHELL_VIRTUAL_URL,
            true,
            false,
            true
        ));

        for other in [
            "about:blank",
            "data:text/html,hello",
            "https://kettu-plugin.invalid/other",
        ] {
            assert!(!is_allowed_initial_top_navigation(
                other, true, false, false
            ));
        }

        // 4 MiB document passes validation (exceeds old ~2 MiB NavigateToString IPC cap).
        let large_doc = format!(
            "<!doctype html><html><body>{}</body></html>",
            "a".repeat(4 * 1024 * 1024)
        );
        assert!(validate_open_inputs(&large_doc, TOKEN).is_ok());
    }

    #[test]
    fn resource_firewall_aligns_with_plugin_frame_csp_and_blocks_network() {
        assert!(is_allowed_web_resource(
            SHELL_VIRTUAL_URL,
            WebResourceKind::Document
        ));
        assert!(is_allowed_web_resource(
            "data:text/css,body{color:red}",
            WebResourceKind::Stylesheet
        ));
        assert!(is_allowed_web_resource(
            "blob:null/style-1",
            WebResourceKind::Stylesheet
        ));
        assert!(is_allowed_web_resource(
            "data:text/javascript,console.log(1)",
            WebResourceKind::Script
        ));
        assert!(!is_allowed_web_resource(
            "blob:null/script-1",
            WebResourceKind::Script
        ));
        assert!(is_allowed_web_resource(
            "data:text/vtt,WEBVTT",
            WebResourceKind::TextTrack
        ));
        assert!(is_allowed_web_resource(
            "blob:null/asset-1",
            WebResourceKind::Other
        ));

        // Network, file, and connect-src contexts remain hard-blocked.
        for uri in [
            "https://evil.example/a.css",
            "http://127.0.0.1:8080/x",
            "file:///C:/Windows/win.ini",
            "ws://127.0.0.1:9000",
        ] {
            for kind in [
                WebResourceKind::Document,
                WebResourceKind::Stylesheet,
                WebResourceKind::Script,
                WebResourceKind::Image,
                WebResourceKind::Font,
                WebResourceKind::Media,
                WebResourceKind::TextTrack,
                WebResourceKind::Fetch,
                WebResourceKind::XmlHttpRequest,
                WebResourceKind::BlockedNetwork,
                WebResourceKind::Other,
            ] {
                assert!(
                    !is_allowed_web_resource(uri, kind),
                    "expected {uri} ({kind:?}) to be blocked"
                );
            }
        }
        assert!(!is_allowed_web_resource(
            "data:text/plain,hi",
            WebResourceKind::Fetch
        ));
        assert!(!is_allowed_web_resource(
            "blob:null/x",
            WebResourceKind::XmlHttpRequest
        ));
        assert!(!is_allowed_web_resource(
            "data:text/plain,hi",
            WebResourceKind::BlockedNetwork
        ));
    }

    #[test]
    fn each_engine_accepts_only_its_own_shell() {
        let live = json!({ "token": TOKEN, "data": { "t": "live" } }).to_string();
        let webkit = "about:blank";
        let webview = SHELL_VIRTUAL_URL;
        assert_eq!(
            parse_webkit_message(webkit, webkit, &live, TOKEN),
            Ok(FrameWindowEvent::Live)
        );
        for (source, current) in [(webkit, webview), (webview, webkit)] {
            assert_eq!(
                parse_frame_web_message(source, current, &live, TOKEN),
                Err(ERR_OPERATION_RESTRICTED)
            );
            assert_eq!(
                parse_webkit_message(source, current, &live, TOKEN),
                Err(ERR_OPERATION_RESTRICTED)
            );
        }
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
