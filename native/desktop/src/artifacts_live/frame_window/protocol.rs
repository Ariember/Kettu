//! Pure protocol validation and policy checks for the isolated artifact interactive HTML window.
//!
//! Kept platform-independent so every security boundary and message schema can be unit-tested
//! on all targets without requiring a Win32 message loop or WebView2 runtime.

#![cfg_attr(not(windows), allow(dead_code))]

use serde_json::{Value, json};

pub(crate) const BRIDGE_TOKEN_LEN: usize = 64;
pub(crate) const SHELL_URL: &str = "https://kettu-artifact.invalid/shell";
pub(crate) const MAX_DOCUMENT_BYTES: usize = 12 * 1024 * 1024;
pub(crate) const MAX_WEB_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_LOG_CHARS: usize = 1_000;
pub(crate) const MAX_COMMENT_CHARS: usize = 4_000;
pub(crate) const MAX_EDIT_TEXT_CHARS: usize = 10_000;
pub(crate) const MAX_PATH_CHARS: usize = 512;
pub(crate) const MAX_CAPTURE_PNG_BYTES: usize = 6 * 1024 * 1024;
pub(crate) const CAPTURE_MIN_DIM: u32 = 120;
pub(crate) const CAPTURE_MAX_WIDTH: u32 = 1_600;
pub(crate) const CAPTURE_MAX_HEIGHT: u32 = 2_400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CapturedPng {
    pub(crate) png_bytes: Vec<u8>,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

pub(crate) const ERR_REQUEST_FAILED: &str = "request_failed";
pub(crate) const ERR_OPERATION_RESTRICTED: &str = "operation_restricted";
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const ERR_AGENT_UNAVAILABLE: &str = "agent_unavailable";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum WebResourceKind {
    Document,
    Image,
    Font,
    Media,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FramePosition {
    Slide(usize),
    Sheet(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ArtifactFrameEvent {
    Live,
    Draft(bool),
    Position {
        position: FramePosition,
        revision: u32,
    },
    Select {
        selection: Value,
    },
    Pin {
        thread_id: String,
    },
    EditElement {
        path: String,
        offset: u64,
        style: Value,
        text: Option<String>,
    },
    SetParams {
        path: String,
        values: Value,
    },
    Comment {
        body: String,
        anchor: Value,
    },
    Reply {
        thread_id: String,
        body: String,
    },
    Resolve {
        thread_id: String,
        resolved: bool,
    },
    RuntimeCall {
        req_id: String,
        message: Value,
    },
    VfsRead {
        req_id: String,
        path: String,
    },
    Navigate {
        path: String,
    },
    Log {
        text: String,
    },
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
    source == SHELL_URL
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
    uri == SHELL_URL
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_allowed_subframe_navigation(uri: &str, is_redirected: bool) -> bool {
    if is_redirected {
        return false;
    }
    uri.eq_ignore_ascii_case("about:srcdoc") || uri.eq_ignore_ascii_case("about:blank")
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_allowed_web_resource(uri: &str, kind: WebResourceKind) -> bool {
    match kind {
        WebResourceKind::Document => {
            uri.eq_ignore_ascii_case("about:blank") || uri.eq_ignore_ascii_case("about:srcdoc")
        }
        WebResourceKind::Image => {
            has_ascii_prefix_ignore_case(uri, "data:image/")
                || has_ascii_prefix_ignore_case(uri, "blob:")
        }
        WebResourceKind::Font => has_ascii_prefix_ignore_case(uri, "data:"),
        WebResourceKind::Media => {
            has_ascii_prefix_ignore_case(uri, "data:") || has_ascii_prefix_ignore_case(uri, "blob:")
        }
        WebResourceKind::Other => {
            has_ascii_prefix_ignore_case(uri, "data:") || has_ascii_prefix_ignore_case(uri, "blob:")
        }
    }
}

fn is_safe_relative_path(path: &str) -> bool {
    if path.is_empty()
        || path.len() > MAX_PATH_CHARS
        || path.starts_with('/')
        || path.contains('\\')
        || path.chars().any(char::is_control)
    {
        return false;
    }
    !path
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

/// Validates a top-level `WebMessageReceived` envelope from the trusted artifact parent shell.
pub(crate) fn parse_frame_web_message(
    message_source: &str,
    webview_source: &str,
    raw_message: &str,
    expected_token: &str,
) -> Result<ArtifactFrameEvent, &'static str> {
    if !is_allowed_top_level_source(message_source) || !is_allowed_top_level_source(webview_source)
    {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    parse_envelope(raw_message, expected_token)
}

// The isolated WebKit helper pins its top-level document to about:blank.
// Keep that origin separate from the WebView2 shell's navigation policy.
#[cfg(any(not(windows), test))]
pub(super) fn parse_webkit_message(
    message_source: &str,
    webview_source: &str,
    raw_message: &str,
    expected_token: &str,
) -> Result<ArtifactFrameEvent, &'static str> {
    if message_source != "about:blank" || webview_source != "about:blank" {
        return Err(ERR_OPERATION_RESTRICTED);
    }
    parse_envelope(raw_message, expected_token)
}

fn parse_envelope(
    raw_message: &str,
    expected_token: &str,
) -> Result<ArtifactFrameEvent, &'static str> {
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
        "live" => Ok(ArtifactFrameEvent::Live),
        "position" => {
            let number = |key: &str| {
                data.get(key)
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or(ERR_REQUEST_FAILED)
            };
            let revision = number("revision")?;
            if revision == 0 || data.len() != 4 {
                return Err(ERR_REQUEST_FAILED);
            }
            let index = number("index")? as usize;
            let position = match data.get("kind").and_then(Value::as_str) {
                Some("slides") => FramePosition::Slide(index),
                Some("sheet") => FramePosition::Sheet(index),
                _ => return Err(ERR_REQUEST_FAILED),
            };
            Ok(ArtifactFrameEvent::Position { position, revision })
        }
        "draft" => data
            .get("dirty")
            .and_then(Value::as_bool)
            .map(ArtifactFrameEvent::Draft)
            .ok_or(ERR_REQUEST_FAILED),
        "closed" => Ok(ArtifactFrameEvent::Closed),
        "select" => {
            let selection = data.get("selection").cloned().unwrap_or(Value::Null);
            Ok(ArtifactFrameEvent::Select { selection })
        }
        "pin" => {
            let thread_id = data
                .get("threadId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if thread_id.is_empty() || thread_id.len() > 128 {
                return Err(ERR_REQUEST_FAILED);
            }
            Ok(ArtifactFrameEvent::Pin { thread_id })
        }
        "editElement" => {
            let Some(path) = data.get("path").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            if !is_safe_relative_path(path) {
                return Err(ERR_REQUEST_FAILED);
            }
            let Some(offset) = data.get("offset").and_then(Value::as_u64) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let style = data.get("style").cloned().unwrap_or(Value::Null);
            let text = match data.get("text") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) if s.chars().count() <= MAX_EDIT_TEXT_CHARS => {
                    Some(s.clone())
                }
                _ => return Err(ERR_REQUEST_FAILED),
            };
            Ok(ArtifactFrameEvent::EditElement {
                path: path.to_owned(),
                offset,
                style,
                text,
            })
        }
        "setParams" => {
            let Some(path) = data.get("path").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            if !is_safe_relative_path(path) {
                return Err(ERR_REQUEST_FAILED);
            }
            let Some(values) = data.get("values").filter(|v| v.is_object()) else {
                return Err(ERR_REQUEST_FAILED);
            };
            Ok(ArtifactFrameEvent::SetParams {
                path: path.to_owned(),
                values: values.clone(),
            })
        }
        "comment" => {
            let Some(body) = data.get("body").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let trimmed = body.trim();
            if trimmed.is_empty() || trimmed.chars().count() > MAX_COMMENT_CHARS {
                return Err(ERR_REQUEST_FAILED);
            }
            let anchor = data.get("anchor").cloned().unwrap_or(Value::Null);
            Ok(ArtifactFrameEvent::Comment {
                body: trimmed.to_owned(),
                anchor,
            })
        }
        "reply" => {
            let Some(thread_id) = data.get("threadId").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let Some(body) = data.get("body").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let trimmed = body.trim();
            if thread_id.is_empty()
                || thread_id.len() > 128
                || trimmed.is_empty()
                || trimmed.chars().count() > MAX_COMMENT_CHARS
            {
                return Err(ERR_REQUEST_FAILED);
            }
            Ok(ArtifactFrameEvent::Reply {
                thread_id: thread_id.to_owned(),
                body: trimmed.to_owned(),
            })
        }
        "resolve" => {
            let Some(thread_id) = data.get("threadId").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let Some(resolved) = data.get("resolved").and_then(Value::as_bool) else {
                return Err(ERR_REQUEST_FAILED);
            };
            if thread_id.is_empty() || thread_id.len() > 128 {
                return Err(ERR_REQUEST_FAILED);
            }
            Ok(ArtifactFrameEvent::Resolve {
                thread_id: thread_id.to_owned(),
                resolved,
            })
        }
        "runtime" => {
            let Some(req_id) = data.get("id").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let Some(message) = data.get("message").filter(|v| v.is_object()) else {
                return Err(ERR_REQUEST_FAILED);
            };
            if req_id.is_empty() || req_id.len() > 64 {
                return Err(ERR_REQUEST_FAILED);
            }
            Ok(ArtifactFrameEvent::RuntimeCall {
                req_id: req_id.to_owned(),
                message: message.clone(),
            })
        }
        "vfs" => {
            let Some(req_id) = data.get("id").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let Some(path) = data.get("path").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            if req_id.is_empty() || req_id.len() > 64 || !is_safe_relative_path(path) {
                return Err(ERR_REQUEST_FAILED);
            }
            Ok(ArtifactFrameEvent::VfsRead {
                req_id: req_id.to_owned(),
                path: path.to_owned(),
            })
        }
        "navigate" => {
            let Some(path) = data.get("path").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            if !is_safe_relative_path(path) {
                return Err(ERR_REQUEST_FAILED);
            }
            Ok(ArtifactFrameEvent::Navigate {
                path: path.to_owned(),
            })
        }
        "log" => {
            let Some(text) = data.get("text").and_then(Value::as_str) else {
                return Err(ERR_REQUEST_FAILED);
            };
            let clean: String = text.chars().take(MAX_LOG_CHARS).collect();
            Ok(ArtifactFrameEvent::Log { text: clean })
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

pub(crate) fn validate_capture_document(document: &str) -> Result<(), &'static str> {
    if document.trim().is_empty()
        || document.len() > MAX_DOCUMENT_BYTES
        || document.as_bytes().contains(&0)
    {
        return Err(ERR_REQUEST_FAILED);
    }
    Ok(())
}

pub(crate) fn clamp_capture_dimensions(width: u32, height: u32) -> (u32, u32) {
    let w = width.clamp(CAPTURE_MIN_DIM, CAPTURE_MAX_WIDTH);
    let h = height.clamp(CAPTURE_MIN_DIM, CAPTURE_MAX_HEIGHT);
    (w, h)
}

/// Parses `(width, height)` from a valid PNG header and IHDR chunk.
pub(crate) fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    if bytes.len() < 24 || bytes[..8] != PNG_SIG {
        return None;
    }
    let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if ihdr_len != 13 || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 || width > 8_192 || height > 8_192 {
        return None;
    }
    Some((width, height))
}

/// Decodes and validates a CDP `Page.captureScreenshot` JSON response (`{"data":"<base64>"}`).
pub(crate) fn parse_cdp_screenshot_png(
    result_json: &str,
    max_bytes: usize,
) -> Result<CapturedPng, &'static str> {
    let parsed: Value = serde_json::from_str(result_json).map_err(|_| ERR_REQUEST_FAILED)?;
    let b64 = parsed["data"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(ERR_REQUEST_FAILED)?;
    let png_bytes = crate::base64::decode_base64(b64, max_bytes).ok_or(ERR_REQUEST_FAILED)?;
    let (width, height) = parse_png_dimensions(&png_bytes).ok_or(ERR_REQUEST_FAILED)?;
    Ok(CapturedPng {
        png_bytes,
        width,
        height,
    })
}

fn has_ascii_prefix_ignore_case(value: &str, prefix: &str) -> bool {
    value
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOK: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn webkit_requires_its_own_top_level_document_and_bound_token() {
        let wire = json!({"token":TOK, "data":{"t":"live"}}).to_string();
        let parse = |source, current, token| parse_webkit_message(source, current, &wire, token);
        assert_eq!(
            parse("about:blank", "about:blank", TOK),
            Ok(ArtifactFrameEvent::Live)
        );
        for origin in [SHELL_URL, "about:srcdoc", "https://example.org"] {
            assert_eq!(
                parse(origin, "about:blank", TOK),
                Err(ERR_OPERATION_RESTRICTED)
            );
            assert_eq!(
                parse("about:blank", origin, TOK),
                Err(ERR_OPERATION_RESTRICTED)
            );
        }
        assert_eq!(
            parse("about:blank", "about:blank", &"0".repeat(64)),
            Err(ERR_OPERATION_RESTRICTED)
        );
    }

    #[test]
    fn positions_only_accept_typed_pages_and_integer_indices() {
        let parse = |kind: &str, index: Value, revision: u32| {
            let msg = json!({"token":TOK, "data":{
                "t":"position", "kind":kind, "index":index, "revision":revision,
            }});
            parse_frame_web_message(SHELL_URL, SHELL_URL, &msg.to_string(), TOK)
        };
        assert_eq!(
            parse("slides", json!(0), 7),
            Ok(ArtifactFrameEvent::Position {
                position: FramePosition::Slide(0),
                revision: 7,
            })
        );
        assert_eq!(
            parse("sheet", json!(2), 1),
            Ok(ArtifactFrameEvent::Position {
                position: FramePosition::Sheet(2),
                revision: 1,
            })
        );
        for index in [json!(-1), json!(1.5), json!("1"), json!(u64::MAX)] {
            assert_eq!(parse("sheet", index, 1), Err(ERR_REQUEST_FAILED));
        }
        assert_eq!(parse("web", json!(0), 1), Err(ERR_REQUEST_FAILED));
        assert_eq!(parse("sheet", json!(0), 0), Err(ERR_REQUEST_FAILED));
    }

    #[test]
    fn validates_tokens_sources_and_messages() {
        assert!(validate_open_inputs("<html></html>", TOK).is_ok());
        assert_eq!(
            validate_open_inputs("<html></html>", "short"),
            Err(ERR_REQUEST_FAILED)
        );
        assert!(is_allowed_web_resource(
            "about:srcdoc",
            WebResourceKind::Document
        ));
        assert!(!is_allowed_web_resource(
            "https://evil.example/a.js",
            WebResourceKind::Other
        ));

        // Reject wrong source origin and wrong token.
        let bad_origin = parse_frame_web_message(
            "https://evil.example/",
            SHELL_URL,
            &json!({ "token": TOK, "data": { "t": "live" } }).to_string(),
            TOK,
        );
        assert_eq!(bad_origin, Err(ERR_OPERATION_RESTRICTED));

        let bad_tok = parse_frame_web_message(
            SHELL_URL,
            SHELL_URL,
            &json!({ "token": "f".repeat(64), "data": { "t": "live" } }).to_string(),
            TOK,
        );
        assert_eq!(bad_tok, Err(ERR_OPERATION_RESTRICTED));

        // Valid editElement and path traversal rejection.
        let edit = parse_frame_web_message(
            SHELL_URL,
            SHELL_URL,
            &json!({
                "token": TOK,
                "data": { "t": "editElement", "path": "index.html", "offset": 42, "style": { "color": "#112233" }, "text": "Hi" }
            })
            .to_string(),
            TOK,
        );
        assert!(matches!(
            edit,
            Ok(ArtifactFrameEvent::EditElement { offset: 42, .. })
        ));

        let traversal = parse_frame_web_message(
            SHELL_URL,
            SHELL_URL,
            &json!({
                "token": TOK,
                "data": { "t": "vfs", "id": "k1", "path": "../etc/passwd" }
            })
            .to_string(),
            TOK,
        );
        assert_eq!(traversal, Err(ERR_REQUEST_FAILED));
    }

    #[test]
    fn only_the_initial_in_memory_shell_can_publish_drafts() {
        assert!(is_allowed_initial_top_navigation(
            SHELL_URL, true, false, false
        ));
        assert!(!is_allowed_initial_top_navigation(
            SHELL_URL, false, false, false
        ));
        assert!(!is_allowed_initial_top_navigation(
            SHELL_URL, true, true, false
        ));
        assert!(!is_allowed_initial_top_navigation(
            SHELL_URL, true, false, true
        ));
        assert!(!is_allowed_web_resource(
            SHELL_URL,
            WebResourceKind::Document
        ));
        let draft =
            |dirty| json!({ "token": TOK, "data": { "t": "draft", "dirty": dirty } }).to_string();
        for uri in [
            "about:srcdoc",
            "about:blank",
            "data:text/html,hi",
            "https://kettu-artifact.invalid/shell?replay",
        ] {
            assert!(!is_allowed_initial_top_navigation(uri, true, false, false));
            assert_eq!(
                parse_frame_web_message(uri, SHELL_URL, &draft(json!(true)), TOK),
                Err(ERR_OPERATION_RESTRICTED)
            );
        }
        assert_eq!(
            parse_frame_web_message(SHELL_URL, SHELL_URL, &draft(json!(true)), TOK),
            Ok(ArtifactFrameEvent::Draft(true))
        );
        assert_eq!(
            parse_frame_web_message(SHELL_URL, SHELL_URL, &draft(json!("false")), TOK),
            Err(ERR_REQUEST_FAILED)
        );
    }

    #[test]
    fn parses_and_validates_cdp_screenshot_png_and_dimensions() {
        assert_eq!(clamp_capture_dimensions(50, 5000), (120, 2400));
        assert_eq!(clamp_capture_dimensions(720, 480), (720, 480));
        assert!(validate_capture_document("<!doctype html><html></html>").is_ok());
        assert_eq!(validate_capture_document("   "), Err(ERR_REQUEST_FAILED));
        assert_eq!(
            validate_capture_document("<html>\0</html>"),
            Err(ERR_REQUEST_FAILED)
        );

        // Minimal 1x1 transparent PNG.
        let tiny_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let ok = parse_cdp_screenshot_png(
            &json!({ "data": tiny_png_b64 }).to_string(),
            MAX_CAPTURE_PNG_BYTES,
        )
        .expect("valid PNG screenshot");
        assert_eq!(ok.width, 1);
        assert_eq!(ok.height, 1);
        assert!(!ok.png_bytes.is_empty());

        // Rejects non-PNG payloads, missing data, and oversized captures.
        assert_eq!(
            parse_cdp_screenshot_png(
                &json!({ "data": "SGVsbG8=" }).to_string(),
                MAX_CAPTURE_PNG_BYTES,
            ),
            Err(ERR_REQUEST_FAILED)
        );
        assert_eq!(
            parse_cdp_screenshot_png("{}", MAX_CAPTURE_PNG_BYTES),
            Err(ERR_REQUEST_FAILED)
        );
        assert_eq!(
            parse_cdp_screenshot_png(&json!({ "data": tiny_png_b64 }).to_string(), 16),
            Err(ERR_REQUEST_FAILED)
        );
    }
}
