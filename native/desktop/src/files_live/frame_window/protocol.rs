//! Pure protocol validation and policy checks for the isolated file preview window.
//!
//! Kept platform-independent so every security boundary can be unit-tested on all targets
//! without requiring a Win32 message loop or WebView2 runtime.

#![cfg_attr(not(windows), allow(dead_code))]

use serde_json::{Value, json};

pub(super) const BRIDGE_TOKEN_LEN: usize = 64;
/// Caps the offline preview shell document at 12 MiB (matching `web_surface::MAX_DOCUMENT`) so
/// embedded PDF.js and large offline HTML previews stream via `WebResourceRequested` `IStream`
/// without hitting `NavigateToString`'s ~2 MiB IPC cap.
pub(super) const MAX_DOCUMENT_BYTES: usize = 12 * 1024 * 1024;
/// Inbound shell-to-host messages are minimal control events (`live`, `closed`, `error`).
pub(super) const MAX_INBOUND_MESSAGE_BYTES: usize = 1024;
/// Outbound host-to-shell messages carry 512 KiB base64-encoded file chunks (~700 KiB JSON).
pub(super) const MAX_WEB_MESSAGE_BYTES: usize = 1024 * 1024 + 8192;

/// Fixed RFC 2606 virtual URL served strictly from memory via `WebResourceRequested` `IStream`.
pub(super) const SHELL_VIRTUAL_URL: &str = "https://kettu-file-preview.invalid/shell";

pub(super) const ERR_REQUEST_FAILED: &str = "request_failed";
pub(super) const ERR_OPERATION_RESTRICTED: &str = "operation_restricted";
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) const ERR_AGENT_UNAVAILABLE: &str = "agent_unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) enum WebResourceKind {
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
pub(crate) enum PreviewWindowEvent {
    Live,
    Closed,
    Error(&'static str),
}

pub(super) fn is_valid_bridge_token(token: &str) -> bool {
    token.len() == BRIDGE_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub(super) fn validate_open_inputs(document: &str, bridge_token: &str) -> Result<(), &'static str> {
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

pub(super) fn is_allowed_top_level_source(source: &str) -> bool {
    source == SHELL_VIRTUAL_URL
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn is_shell_virtual_document_request(uri: &str, kind: WebResourceKind) -> bool {
    kind == WebResourceKind::Document && uri.eq_ignore_ascii_case(SHELL_VIRTUAL_URL)
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn is_allowed_initial_top_navigation(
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
pub(super) fn is_allowed_subframe_navigation(uri: &str, is_redirected: bool) -> bool {
    if is_redirected {
        return false;
    }
    uri.eq_ignore_ascii_case("about:srcdoc") || uri.eq_ignore_ascii_case("about:blank")
}

/// Offline WebView2 resource firewall for file previews (audio, video, PDF, and HTML):
/// allows only the virtual shell document and offline same-page `data:`/`blob:` subresources while
/// hard-blocking all external network, `file:`, and active network-transport contexts.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn is_allowed_web_resource(uri: &str, kind: WebResourceKind) -> bool {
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

/// Validates a top-level `WebMessageReceived` envelope from the trusted preview shell.
pub(super) fn parse_preview_web_message(
    message_source: &str,
    webview_source: &str,
    raw_message: &str,
    expected_token: &str,
) -> Result<PreviewWindowEvent, &'static str> {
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
) -> Result<PreviewWindowEvent, &'static str> {
    if message_source != "about:blank" || webview_source != "about:blank" {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    parse_envelope(raw_message, expected_token)
}

fn parse_envelope(
    raw_message: &str,
    expected_token: &str,
) -> Result<PreviewWindowEvent, &'static str> {
    if !is_valid_bridge_token(expected_token) {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    if raw_message.is_empty()
        || raw_message.len() > MAX_INBOUND_MESSAGE_BYTES
        || raw_message.as_bytes().contains(&0)
    {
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
    if data.len() != 1 {
        return Err(ERR_REQUEST_FAILED);
    }
    let Some(kind) = data.get("t").and_then(Value::as_str) else {
        return Err(ERR_REQUEST_FAILED);
    };

    match kind {
        "live" => Ok(PreviewWindowEvent::Live),
        "closed" => Ok(PreviewWindowEvent::Closed),
        "error" => Ok(PreviewWindowEvent::Error(ERR_REQUEST_FAILED)),
        _ => Err(ERR_REQUEST_FAILED),
    }
}

/// Encodes an authenticated host-to-shell message for `PostWebMessageAsJson`.
pub(super) fn encode_host_tell(bridge_token: &str, data: &Value) -> Result<String, &'static str> {
    if !is_valid_bridge_token(bridge_token) {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    if !data.is_object() {
        return Err(ERR_REQUEST_FAILED);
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
    const OTHER_TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    #[test]
    fn allows_virtual_shell_navigation_and_large_documents() {
        assert!(is_allowed_top_level_source(SHELL_VIRTUAL_URL));
        assert!(!is_allowed_top_level_source("about:blank"));
        assert!(!is_allowed_top_level_source(
            "https://kettu-file-preview.invalid/other"
        ));
        assert!(!is_allowed_top_level_source(
            "https://kettu-plugin.invalid/shell"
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
            "https://kettu-file-preview.invalid/other",
            WebResourceKind::Document
        ));
        assert!(!is_shell_virtual_document_request(
            "https://kettu-plugin.invalid/shell",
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
            "https://kettu-file-preview.invalid/other",
            "https://kettu-plugin.invalid/shell",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(!is_allowed_initial_top_navigation(
                other, true, false, false
            ));
        }

        assert!(is_allowed_subframe_navigation("about:srcdoc", false));
        assert!(is_allowed_subframe_navigation("about:blank", false));
        assert!(!is_allowed_subframe_navigation("about:srcdoc", true));
        assert!(!is_allowed_subframe_navigation(
            "https://evil.example",
            false
        ));
        assert!(!is_allowed_subframe_navigation(
            "file:///C:/Windows/win.ini",
            false
        ));
        assert!(!is_allowed_subframe_navigation(
            "data:text/html,<script>",
            false
        ));

        // 4 MiB document passes validation (exceeds old ~2 MiB NavigateToString IPC cap).
        let large_doc = format!(
            "<!doctype html><html><body>{}</body></html>",
            "a".repeat(4 * 1024 * 1024)
        );
        assert!(validate_open_inputs(&large_doc, TOKEN).is_ok());

        assert_eq!(validate_open_inputs("   ", TOKEN), Err(ERR_REQUEST_FAILED));
        assert_eq!(
            validate_open_inputs("<html>\0</html>", TOKEN),
            Err(ERR_REQUEST_FAILED)
        );
        assert_eq!(
            validate_open_inputs("<html></html>", "bad-token"),
            Err(ERR_REQUEST_FAILED)
        );
        assert_eq!(
            validate_open_inputs("<html></html>", &TOKEN.to_uppercase()),
            Err(ERR_REQUEST_FAILED)
        );
        let oversized_doc = "a".repeat(MAX_DOCUMENT_BYTES + 1);
        assert_eq!(
            validate_open_inputs(&oversized_doc, TOKEN),
            Err(ERR_REQUEST_FAILED)
        );
    }

    #[test]
    fn resource_firewall_allows_offline_preview_assets_and_blocks_network_and_files() {
        assert!(is_allowed_web_resource(
            SHELL_VIRTUAL_URL,
            WebResourceKind::Document
        ));
        assert!(is_allowed_web_resource(
            "about:blank",
            WebResourceKind::Document
        ));
        assert!(is_allowed_web_resource(
            "about:srcdoc",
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
            "data:image/png;base64,AA==",
            WebResourceKind::Image
        ));
        assert!(is_allowed_web_resource(
            "blob:null/image-1",
            WebResourceKind::Image
        ));
        assert!(!is_allowed_web_resource(
            "data:text/html,<script>1</script>",
            WebResourceKind::Image
        ));
        assert!(is_allowed_web_resource(
            "data:font/woff2;base64,AA==",
            WebResourceKind::Font
        ));
        assert!(!is_allowed_web_resource(
            "blob:null/font-1",
            WebResourceKind::Font
        ));
        assert!(is_allowed_web_resource(
            "blob:null/audio-1",
            WebResourceKind::Media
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
            "https://kettu-plugin.invalid/shell",
            "http://127.0.0.1:8080/x",
            "file:///C:/Windows/win.ini",
            "ws://127.0.0.1:9000",
            "wss://evil.example/socket",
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
    fn each_engine_accepts_only_its_own_shell_and_preview_events() {
        let webkit = "about:blank";
        let webview = SHELL_VIRTUAL_URL;
        for (kind, expected) in [
            ("live", PreviewWindowEvent::Live),
            ("closed", PreviewWindowEvent::Closed),
            ("error", PreviewWindowEvent::Error(ERR_REQUEST_FAILED)),
        ] {
            let wire = json!({ "token": TOKEN, "data": { "t": kind } }).to_string();
            assert_eq!(
                parse_preview_web_message(webview, webview, &wire, TOKEN),
                Ok(expected.clone())
            );
            assert_eq!(
                parse_webkit_message(webkit, webkit, &wire, TOKEN),
                Ok(expected)
            );
            for (source, current) in [
                (webkit, webview),
                (webview, webkit),
                ("about:srcdoc", webview),
                ("https://evil.example", webview),
                ("about:srcdoc", webkit),
            ] {
                assert_eq!(
                    parse_preview_web_message(source, current, &wire, TOKEN),
                    Err(ERR_OPERATION_RESTRICTED)
                );
                assert_eq!(
                    parse_webkit_message(source, current, &wire, TOKEN),
                    Err(ERR_OPERATION_RESTRICTED)
                );
            }
        }
    }

    #[test]
    fn rejects_removed_plugin_events_and_extra_fields() {
        let rejected = [
            json!({ "token": TOKEN, "data": { "t": "message", "json": "{\"op\":\"ping\"}", "clicked": false } }),
            json!({ "token": TOKEN, "data": { "t": "say", "json": "{}" } }),
            json!({ "token": TOKEN, "data": { "t": "log", "text": "hello" } }),
            json!({ "token": TOKEN, "data": { "t": "height", "px": 240 } }),
            json!({ "token": TOKEN, "data": { "t": "reload" } }),
            json!({ "token": TOKEN, "data": { "t": "stopped", "why": "flood" } }),
            json!({ "token": TOKEN, "data": { "t": "stopped", "why": "failed" } }),
            json!({ "token": TOKEN, "data": { "t": "live", "extra": 1 } }),
            json!({ "token": TOKEN, "data": { "t": "closed", "reason": "user" } }),
            json!({ "token": TOKEN, "data": { "t": "error", "code": "agent_unavailable" } }),
            json!({ "token": TOKEN, "data": { "t": "live" }, "extra": true }),
            json!({ "token": TOKEN, "data": "live" }),
            json!({ "token": TOKEN, "data": {} }),
            json!({ "token": TOKEN, "data": { "t": 123 } }),
        ];
        for payload in rejected {
            let wire = payload.to_string();
            assert_eq!(
                parse_preview_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &wire, TOKEN),
                Err(ERR_REQUEST_FAILED),
                "WebView2 must reject {wire}"
            );
            assert_eq!(
                parse_webkit_message("about:blank", "about:blank", &wire, TOKEN),
                Err(ERR_REQUEST_FAILED),
                "WebKit must reject {wire}"
            );
        }

        for malformed in ["", "not-json", "{\"token\":\""] {
            assert_eq!(
                parse_preview_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, malformed, TOKEN),
                Err(ERR_REQUEST_FAILED)
            );
            assert_eq!(
                parse_webkit_message("about:blank", "about:blank", malformed, TOKEN),
                Err(ERR_REQUEST_FAILED)
            );
        }
    }

    #[test]
    fn enforces_anti_spoofing_and_message_size_limits() {
        assert!(constant_time_eq(TOKEN.as_bytes(), TOKEN.as_bytes()));
        assert!(!constant_time_eq(TOKEN.as_bytes(), OTHER_TOKEN.as_bytes()));
        assert!(!constant_time_eq(b"short", b"longer"));

        let wrong_token = json!({ "token": OTHER_TOKEN, "data": { "t": "live" } }).to_string();
        assert_eq!(
            parse_preview_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &wrong_token, TOKEN),
            Err(ERR_OPERATION_RESTRICTED)
        );
        assert_eq!(
            parse_webkit_message("about:blank", "about:blank", &wrong_token, TOKEN),
            Err(ERR_OPERATION_RESTRICTED)
        );

        let missing_token = json!({ "data": { "t": "live" }, "other": 1 }).to_string();
        assert_eq!(
            parse_preview_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &missing_token, TOKEN),
            Err(ERR_OPERATION_RESTRICTED)
        );

        let valid_live = json!({ "token": TOKEN, "data": { "t": "live" } }).to_string();
        assert_eq!(
            parse_preview_web_message(
                SHELL_VIRTUAL_URL,
                SHELL_VIRTUAL_URL,
                &valid_live,
                "invalid-expected-token"
            ),
            Err(ERR_OPERATION_RESTRICTED)
        );

        // Oversized inbound control message (even with valid JSON/token) is rejected.
        let padded = format!(
            "{{\"token\":\"{TOKEN}\",\"data\":{{\"t\":\"live\"}}}} {}",
            " ".repeat(MAX_INBOUND_MESSAGE_BYTES)
        );
        assert!(padded.len() > MAX_INBOUND_MESSAGE_BYTES);
        assert_eq!(
            parse_preview_web_message(SHELL_VIRTUAL_URL, SHELL_VIRTUAL_URL, &padded, TOKEN),
            Err(ERR_REQUEST_FAILED)
        );

        // Outbound host-to-shell allows full 512 KiB base64 chunks while rejecting oversize/invalid.
        let chunk_b64 = "A".repeat((512 * 1024usize).div_ceil(3) * 4);
        let chunk_payload = json!({
            "mime": "application/pdf",
            "offset": 0,
            "end": 512 * 1024,
            "size": 1024 * 1024,
            "data": chunk_b64,
        });
        assert!(encode_host_tell(TOKEN, &chunk_payload).is_ok());
        assert_eq!(
            encode_host_tell("bad-token", &chunk_payload),
            Err(ERR_OPERATION_RESTRICTED)
        );
        assert_eq!(
            encode_host_tell(TOKEN, &json!("not-an-object")),
            Err(ERR_REQUEST_FAILED)
        );
        let oversized_tell = json!({ "data": "A".repeat(MAX_WEB_MESSAGE_BYTES) });
        assert_eq!(
            encode_host_tell(TOKEN, &oversized_tell),
            Err(ERR_REQUEST_FAILED)
        );
    }
}
