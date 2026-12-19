//! Pure protocol validation and policy checks for the isolated GenUI HTML window.
//!
//! Kept platform-independent so every security boundary can be unit-tested on
//! all targets without requiring a Win32 message loop or WebView2 runtime.

use serde_json::Value;

pub(super) const BRIDGE_TOKEN_LEN: usize = 64;
pub(super) const MAX_WEB_MESSAGE_BYTES: usize = 128 * 1024;
pub(super) const MAX_DOCUMENT_BYTES: usize = 1536 * 1024;
pub(super) const CANCEL_JSON: &str = r#"{"kind":"cancel"}"#;

pub(super) const ERR_REQUEST_FAILED: &str = "request_failed";
pub(super) const ERR_OPERATION_RESTRICTED: &str = "operation_restricted";
pub(super) const ERR_AGENT_UNAVAILABLE: &str = "agent_unavailable";
#[cfg_attr(windows, allow(dead_code))]
pub(super) const ERR_UNSUPPORTED_OP: &str = "unsupported_op";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WebResourceKind {
    Document,
    Image,
    Font,
    Other,
}

/// Validates that a bridge token is exactly 64 lowercase ASCII hex characters.
pub(super) fn is_valid_bridge_token(token: &str) -> bool {
    token.len() == BRIDGE_TOKEN_LEN
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time byte comparison for bridge tokens.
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

/// Validates inputs passed to `open(...)` before allocating any OS resources.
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

/// Only `about:blank` (the origin assigned by `NavigateToString`) is accepted as
/// the trusted top-level shell source.
pub(super) fn is_allowed_top_level_source(source: &str) -> bool {
    source.eq_ignore_ascii_case("about:blank")
}

/// Allows only the single initial `NavigateToString` top-level load.
///
/// Edge WebView2 reports `about:blank` (or `data:text/html,...` on some builds)
/// for the programmatic `NavigateToString` call; any user-initiated, redirected,
/// or subsequent top-level navigation is rejected.
pub(super) fn is_allowed_initial_top_navigation(
    uri: &str,
    initial_pending: bool,
    is_user_initiated: bool,
    is_redirected: bool,
) -> bool {
    if !initial_pending || is_user_initiated || is_redirected {
        return false;
    }
    uri.eq_ignore_ascii_case("about:blank") || has_ascii_prefix_ignore_case(uri, "data:text/html")
}

/// Subframes may only load `about:srcdoc` or `about:blank` without redirection.
pub(super) fn is_allowed_subframe_navigation(uri: &str, is_redirected: bool) -> bool {
    if is_redirected {
        return false;
    }
    uri.eq_ignore_ascii_case("about:srcdoc") || uri.eq_ignore_ascii_case("about:blank")
}

/// Offline resource policy mirroring `GENUI_SANDBOX_CSP`:
/// no network, file, browser-internal, or external schemes are ever permitted.
pub(super) fn is_allowed_web_resource(uri: &str, kind: WebResourceKind) -> bool {
    match kind {
        WebResourceKind::Document => {
            uri.eq_ignore_ascii_case("about:blank") || uri.eq_ignore_ascii_case("about:srcdoc")
        }
        WebResourceKind::Image => {
            has_ascii_prefix_ignore_case(uri, "data:image/")
                || has_ascii_prefix_ignore_case(uri, "blob:")
        }
        WebResourceKind::Font => has_ascii_prefix_ignore_case(uri, "data:"),
        WebResourceKind::Other => false,
    }
}

/// Validates a top-level `WebMessageReceived` payload from the trusted parent shell
/// and returns the re-serialized JSON string of its `data` field.
pub(super) fn parse_web_message(
    message_source: &str,
    webview_source: &str,
    raw_message: &str,
    expected_token: &str,
) -> Result<String, &'static str> {
    if !is_allowed_top_level_source(message_source) || !is_allowed_top_level_source(webview_source)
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

    let Some(data) = envelope.get("data") else {
        return Err(ERR_REQUEST_FAILED);
    };
    if !data.is_object() {
        return Err(ERR_REQUEST_FAILED);
    }

    let serialized = serde_json::to_string(data).map_err(|_| ERR_REQUEST_FAILED)?;
    if serialized.len() > MAX_WEB_MESSAGE_BYTES {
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

    const VALID_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const OTHER_TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    #[test]
    fn bridge_token_requires_64_lowercase_hex() {
        assert!(is_valid_bridge_token(VALID_TOKEN));
        assert!(!is_valid_bridge_token(""));
        assert!(!is_valid_bridge_token(&VALID_TOKEN[..63]));
        assert!(!is_valid_bridge_token(&format!("{VALID_TOKEN}0")));
        assert!(!is_valid_bridge_token(&VALID_TOKEN.to_uppercase()));
        assert!(!is_valid_bridge_token(&format!("{}g", &VALID_TOKEN[..63])));
    }

    #[test]
    fn open_inputs_reject_empty_nul_oversize_and_bad_token() {
        assert!(validate_open_inputs("<!doctype html><html></html>", VALID_TOKEN).is_ok());
        assert_eq!(
            validate_open_inputs("   ", VALID_TOKEN),
            Err(ERR_REQUEST_FAILED)
        );
        assert_eq!(
            validate_open_inputs("<html>\0</html>", VALID_TOKEN),
            Err(ERR_REQUEST_FAILED)
        );
        assert_eq!(
            validate_open_inputs("<html></html>", "not-a-token"),
            Err(ERR_REQUEST_FAILED)
        );
        let huge = "a".repeat(MAX_DOCUMENT_BYTES + 1);
        assert_eq!(
            validate_open_inputs(&huge, VALID_TOKEN),
            Err(ERR_REQUEST_FAILED)
        );
    }

    #[test]
    fn navigation_and_resource_policies_are_strictly_offline() {
        assert!(is_allowed_initial_top_navigation(
            "about:blank",
            true,
            false,
            false
        ));
        assert!(!is_allowed_initial_top_navigation(
            "about:blank",
            false,
            false,
            false
        ));
        assert!(!is_allowed_initial_top_navigation(
            "about:blank",
            true,
            true,
            false
        ));
        assert!(!is_allowed_initial_top_navigation(
            "about:blank",
            true,
            false,
            true
        ));
        assert!(!is_allowed_initial_top_navigation(
            "https://example.com",
            true,
            false,
            false
        ));

        assert!(is_allowed_subframe_navigation("about:srcdoc", false));
        assert!(is_allowed_subframe_navigation("about:blank", false));
        assert!(!is_allowed_subframe_navigation("about:srcdoc", true));
        assert!(!is_allowed_subframe_navigation(
            "https://example.com",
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

        assert!(is_allowed_web_resource(
            "data:image/png;base64,AA==",
            WebResourceKind::Image
        ));
        assert!(is_allowed_web_resource(
            "blob:null/123",
            WebResourceKind::Image
        ));
        assert!(is_allowed_web_resource(
            "data:font/woff2;base64,AA==",
            WebResourceKind::Font
        ));
        assert!(!is_allowed_web_resource(
            "data:text/html,<script>1</script>",
            WebResourceKind::Image
        ));
        assert!(!is_allowed_web_resource(
            "https://example.com/a.png",
            WebResourceKind::Image
        ));
        assert!(!is_allowed_web_resource(
            "http://127.0.0.1:8080/api",
            WebResourceKind::Other
        ));
        assert!(!is_allowed_web_resource(
            "file:///C:/secret.txt",
            WebResourceKind::Other
        ));
    }

    #[test]
    fn parse_web_message_validates_source_token_shape_and_size() {
        let valid = format!(
            r#"{{"token":"{VALID_TOKEN}","data":{{"kind":"submit","action":"apply","state":{{"ok":true}}}}}}"#
        );
        let parsed = parse_web_message("about:blank", "about:blank", &valid, VALID_TOKEN)
            .expect("valid message should succeed");
        let parsed_val: Value = serde_json::from_str(&parsed).unwrap();
        assert_eq!(parsed_val["kind"], "submit");
        assert_eq!(parsed_val["action"], "apply");
        assert_eq!(parsed_val["state"]["ok"], true);

        // Wrong source is rejected as operation_restricted.
        assert_eq!(
            parse_web_message("https://evil.example", "about:blank", &valid, VALID_TOKEN),
            Err(ERR_OPERATION_RESTRICTED)
        );
        assert_eq!(
            parse_web_message("about:srcdoc", "about:blank", &valid, VALID_TOKEN),
            Err(ERR_OPERATION_RESTRICTED)
        );
        assert_eq!(
            parse_web_message("about:blank", "https://evil.example", &valid, VALID_TOKEN),
            Err(ERR_OPERATION_RESTRICTED)
        );

        // Wrong token is rejected as operation_restricted.
        let wrong_token = format!(r#"{{"token":"{OTHER_TOKEN}","data":{{"kind":"cancel"}}}}"#);
        assert_eq!(
            parse_web_message("about:blank", "about:blank", &wrong_token, VALID_TOKEN),
            Err(ERR_OPERATION_RESTRICTED)
        );

        // Extra top-level keys are rejected.
        let extra_key =
            format!(r#"{{"token":"{VALID_TOKEN}","data":{{"kind":"cancel"}},"extra":1}}"#);
        assert_eq!(
            parse_web_message("about:blank", "about:blank", &extra_key, VALID_TOKEN),
            Err(ERR_REQUEST_FAILED)
        );

        // Non-object data is rejected.
        let non_object_data = format!(r#"{{"token":"{VALID_TOKEN}","data":"cancel"}}"#);
        assert_eq!(
            parse_web_message("about:blank", "about:blank", &non_object_data, VALID_TOKEN),
            Err(ERR_REQUEST_FAILED)
        );

        // Oversize (> 128 KiB) is rejected.
        let big_pad = "x".repeat(MAX_WEB_MESSAGE_BYTES);
        let oversize = format!(
            r#"{{"token":"{VALID_TOKEN}","data":{{"kind":"save","state":{{"pad":"{big_pad}"}}}}}}"#
        );
        assert!(oversize.len() > MAX_WEB_MESSAGE_BYTES);
        assert_eq!(
            parse_web_message("about:blank", "about:blank", &oversize, VALID_TOKEN),
            Err(ERR_REQUEST_FAILED)
        );
    }
}
