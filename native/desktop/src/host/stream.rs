//! Safe in-place tail-append frames for streaming assistant and thinking replies.
use serde::Deserialize;

use crate::{Message, Session};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum AppendKind {
    Assistant,
    Thinking,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ThreadAppend {
    pub(super) index: usize,
    pub(super) kind: AppendKind,
    #[serde(default)]
    pub(super) anchor: Option<Box<str>>,
    pub(super) base_bytes: usize,
    pub(super) text: String,
}

/// Validates a streaming tail-append frame without mutating any state.
pub(super) fn validate_append(
    append: &ThreadAppend,
    session: &Session,
    anchors: &[Option<Box<str>>],
    from: usize,
    live: bool,
) -> Result<(), &'static str> {
    let err = if live {
        "snapshot_failed"
    } else {
        "Unexpected gap in test host thread"
    };
    if append.text.is_empty() || append.index >= from || from > session.messages.len() {
        return Err(err);
    }
    if live && append.anchor.is_none() {
        return Err("snapshot_failed");
    }
    let existing_anchor = anchors.get(append.index).and_then(Option::as_deref);
    if existing_anchor != append.anchor.as_deref() {
        return Err(err);
    }
    let body = match (append.kind, session.messages.get(append.index)) {
        (AppendKind::Assistant, Some(Message::Assistant(body))) => body,
        (
            AppendKind::Thinking,
            Some(Message::Tool {
                title,
                body,
                info: None,
                ..
            }),
        ) if title == "Thinking" => body,
        _ => return Err(err),
    };
    if body.len() != append.base_bytes {
        return Err(err);
    }
    Ok(())
}

/// Appends the validated UTF-8 suffix directly onto the existing message buffer in place.
pub(super) fn apply_append_validated(append: &ThreadAppend, session: &mut Session) -> usize {
    let index = append.index;
    match session.messages.get_mut(index) {
        Some(Message::Assistant(body)) | Some(Message::Tool { body, .. }) => {
            body.push_str(&append.text);
        }
        _ => unreachable!("append target was validated before mutation"),
    }
    session.invalidate_messages(index);
    session.list.remeasure_items(index..index + 1);
    index
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn sample_session(messages: Vec<Message>) -> Session {
        Session::new("test".into(), "Stream", "ClaudeMark", messages)
    }

    #[test]
    fn deserializes_valid_append_and_rejects_unknown_fields() {
        let parsed: ThreadAppend = serde_json::from_value(serde_json::json!({
            "index": 1,
            "kind": "assistant",
            "anchor": "a".repeat(64),
            "baseBytes": 5,
            "text": " world"
        }))
        .unwrap();
        assert_eq!(parsed.index, 1);
        assert_eq!(parsed.kind, AppendKind::Assistant);
        assert_eq!(parsed.base_bytes, 5);
        assert_eq!(parsed.text, " world");

        let unknown = serde_json::from_value::<ThreadAppend>(serde_json::json!({
            "index": 1,
            "kind": "thinking",
            "baseBytes": 0,
            "text": "step",
            "extra": true
        }));
        assert!(unknown.is_err());
    }

    #[test]
    fn appends_utf8_in_place_for_assistant_and_thinking_preserving_state() {
        let mut session = sample_session(vec![
            Message::User("hi".into()),
            Message::Tool {
                title: "Thinking".into(),
                body: "先分析".into(),
                info: None,
                expanded: true,
            },
            Message::Assistant("Hello".into()),
        ]);
        let anchors = vec![Some("u1".into()), Some("t1".into()), Some("a1".into())];

        let tail_rev = session.tail_revision;
        let hist_rev = session.history_revision;
        let assistant_append = ThreadAppend {
            index: 2,
            kind: AppendKind::Assistant,
            anchor: Some("a1".into()),
            base_bytes: "Hello".len(),
            text: " 世界 🚀\u{2028}!".into(),
        };
        validate_append(&assistant_append, &session, &anchors, 3, true).unwrap();
        assert_eq!(apply_append_validated(&assistant_append, &mut session), 2);
        assert_eq!(session.tail_revision, tail_rev.wrapping_add(1));
        assert_eq!(session.history_revision, hist_rev);
        assert_eq!(
            session.messages[2],
            Message::Assistant("Hello 世界 🚀\u{2028}!".into())
        );

        // Appending an earlier Thinking block preserves its expanded state and bumps history_revision.
        let thinking_append = ThreadAppend {
            index: 1,
            kind: AppendKind::Thinking,
            anchor: Some("t1".into()),
            base_bytes: "先分析".len(),
            text: "再实现".into(),
        };
        validate_append(&thinking_append, &session, &anchors, 3, true).unwrap();
        assert_eq!(apply_append_validated(&thinking_append, &mut session), 1);
        assert_eq!(session.history_revision, hist_rev.wrapping_add(1));
        assert!(matches!(
            &session.messages[1],
            Message::Tool { title, body, info: None, expanded: true }
                if title == "Thinking" && body == "先分析再实现"
        ));
    }

    #[test]
    fn rejects_mismatched_anchor_length_kind_and_tool_with_info_without_mutation() {
        let tool_info = Arc::new(crate::session::ToolInfo {
            kind: "other".into(),
            status: "in_progress".into(),
            path: None,
            changes: vec![],
            ..Default::default()
        });
        let session = sample_session(vec![
            Message::User("prompt".into()),
            Message::Tool {
                title: "Thinking".into(),
                body: "tool output".into(),
                info: Some(tool_info),
                expanded: false,
            },
            Message::Assistant("abc".into()),
        ]);
        let anchors = vec![Some("u1".into()), Some("t1".into()), Some("a1".into())];

        // Wrong base_bytes.
        let wrong_len = ThreadAppend {
            index: 2,
            kind: AppendKind::Assistant,
            anchor: Some("a1".into()),
            base_bytes: 2,
            text: "d".into(),
        };
        assert_eq!(
            validate_append(&wrong_len, &session, &anchors, 3, true),
            Err("snapshot_failed")
        );

        // Wrong anchor / missing anchor in live mode.
        let wrong_anchor = ThreadAppend {
            index: 2,
            kind: AppendKind::Assistant,
            anchor: Some("other".into()),
            base_bytes: 3,
            text: "d".into(),
        };
        assert_eq!(
            validate_append(&wrong_anchor, &session, &anchors, 3, true),
            Err("snapshot_failed")
        );
        let missing_anchor = ThreadAppend {
            index: 2,
            kind: AppendKind::Assistant,
            anchor: None,
            base_bytes: 3,
            text: "d".into(),
        };
        assert_eq!(
            validate_append(&missing_anchor, &session, &anchors, 3, true),
            Err("snapshot_failed")
        );

        // Tool with info (even titled "Thinking") must never accept thinking appends.
        let tool_with_info = ThreadAppend {
            index: 1,
            kind: AppendKind::Thinking,
            anchor: Some("t1".into()),
            base_bytes: "tool output".len(),
            text: "!".into(),
        };
        assert_eq!(
            validate_append(&tool_with_info, &session, &anchors, 3, true),
            Err("snapshot_failed")
        );

        // User message, empty text, and index >= from are rejected.
        let user_target = ThreadAppend {
            index: 0,
            kind: AppendKind::Assistant,
            anchor: Some("u1".into()),
            base_bytes: 6,
            text: "!".into(),
        };
        assert!(validate_append(&user_target, &session, &anchors, 3, true).is_err());

        let empty_text = ThreadAppend {
            index: 2,
            kind: AppendKind::Assistant,
            anchor: Some("a1".into()),
            base_bytes: 3,
            text: String::new(),
        };
        assert!(validate_append(&empty_text, &session, &anchors, 3, true).is_err());

        let bad_from = ThreadAppend {
            index: 2,
            kind: AppendKind::Assistant,
            anchor: Some("a1".into()),
            base_bytes: 3,
            text: "d".into(),
        };
        assert!(validate_append(&bad_from, &session, &anchors, 2, true).is_err());
        assert!(validate_append(&bad_from, &session, &anchors, 0, true).is_err());
    }
}
