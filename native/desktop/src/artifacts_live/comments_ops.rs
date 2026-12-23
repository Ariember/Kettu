//! Comment thread management matching upstream semantics:
//! - `artifacts.deleteComment` (immediate if no history, confirmed when sent/has replies)
//! - `artifacts.deleteCommentMessage` (unsent owner messages)
//! - `artifacts.repin` (re-anchoring threads whose target disappeared)
//! - `artifacts.markSent` (sending unsent comment threads to a session with exact `sentComments`)
use gpui::{Context, Window};
use serde_json::{Value, json};

use crate::{
    Workbench,
    artifacts_live::{ActionKind, CommentMessage, CommentTarget, CommentThread, PendingAction},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConfirmDeleteComment {
    pub(crate) id: String,
    pub(crate) thread_id: String,
    pub(crate) message_count: usize,
}

/// Upstream `hasThreadHistory`: threads with sent history, agent replies, or multiple comments
/// confirm before deleting; brand-new unsent single-owner threads delete directly.
pub(crate) fn thread_has_history(thread: &CommentThread) -> bool {
    thread.sent_at.is_some()
        || thread.comments.len() > 1
        || thread.comments.iter().any(|c| c.by_agent)
}

/// Whether a single comment message is an unsent owner message eligible for `markSent` or
/// `deleteCommentMessage`. Legacy threads with `thread.sent_at` treat the root message (`n == 0`)
/// as already sent.
pub(crate) fn is_unsent_owner_comment(thread: &CommentThread, msg: &CommentMessage) -> bool {
    msg.by_owner
        && !msg.by_agent
        && msg.sent_at.is_none()
        && (thread.sent_at.is_none() || msg.n > 0)
}

pub(crate) fn thread_has_unsent_owner_comment(thread: &CommentThread) -> bool {
    !thread.resolved
        && thread
            .comments
            .iter()
            .any(|c| is_unsent_owner_comment(thread, c))
}

pub(crate) fn format_comments_for_session(
    artifact_id: &str,
    title: &str,
    threads: &[&CommentThread],
) -> String {
    let mut out = format!("Comments on artifact \"{title}\" ({artifact_id}):\n");
    for (idx, th) in threads.iter().enumerate() {
        let place = if let Some(page) = &th.anchor_page {
            format!("{page} · {}", th.anchor_text)
        } else if !th.anchor_text.is_empty() {
            th.anchor_text.clone()
        } else {
            th.anchor_path.clone()
        };
        out.push_str(&format!("\n{}. [{}]", idx + 1, place));
        for msg in &th.comments {
            if is_unsent_owner_comment(th, msg) {
                out.push_str(&format!("\n   - {}", msg.body));
            }
        }
    }
    out
}

impl Workbench {
    pub(crate) fn request_live_delete_comment(
        &mut self,
        thread: &CommentThread,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .filter(|d| d.summary.deleted_at.is_none())
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        if !thread_has_history(thread) {
            self.send_live_delete_comment(art_id, thread.id.clone(), cx);
            return;
        }
        self.live_artifacts.confirm_delete_comment = Some(ConfirmDeleteComment {
            id: art_id,
            thread_id: thread.id.clone(),
            message_count: thread.comments.len(),
        });
        cx.notify();
    }

    pub(crate) fn confirm_live_delete_comment(&mut self, cx: &mut Context<Self>) {
        let Some(confirm) = self.live_artifacts.confirm_delete_comment.take() else {
            return;
        };
        self.send_live_delete_comment(confirm.id, confirm.thread_id, cx);
    }

    fn send_live_delete_comment(
        &mut self,
        art_id: String,
        thread_id: String,
        cx: &mut Context<Self>,
    ) {
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "deleteComment",
                "id": art_id,
                "threadId": thread_id,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::DeleteComment {
                    id: art_id,
                    thread_id,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn delete_live_comment_message(
        &mut self,
        thread_id: String,
        comment_n: usize,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .filter(|d| d.summary.deleted_at.is_none())
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "deleteCommentMessage",
                "id": art_id,
                "threadId": thread_id,
                "commentN": comment_n,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::DeleteCommentMessage {
                    id: art_id,
                    thread_id,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn start_live_comment_repin(&mut self, thread_id: String, cx: &mut Context<Self>) {
        self.live_artifacts.repinning_thread_id = Some(thread_id);
        self.live_artifacts.action_error = None;
        cx.notify();
    }

    pub(crate) fn apply_live_comment_repin(
        &mut self,
        target: CommentTarget,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(thread_id) = self.live_artifacts.repinning_thread_id.clone() else {
            return;
        };
        let Some(art_id) = self
            .live_artifacts
            .detail
            .as_ref()
            .filter(|d| d.summary.deleted_at.is_none() && d.version >= d.latest_version)
            .map(|d| d.summary.id.clone())
        else {
            return;
        };
        let anchor = target
            .to_wire_json()
            .unwrap_or_else(|| json!({ "text": "" }));
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "repin",
                "id": art_id,
                "threadId": thread_id,
                "anchor": anchor,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Repin {
                    id: art_id,
                    thread_id,
                },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    /// Sends all unsent open comment threads into the target session composer (and opens that
    /// session), then marks their snapshotted comment indices sent via `artifacts.markSent`.
    pub(crate) fn send_live_comments_to_session(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let Some(detail) = self.live_artifacts.detail.clone() else {
            return;
        };
        if detail.summary.deleted_at.is_some() {
            return;
        }
        let Some(threads) = detail.comments.as_ref() else {
            return;
        };
        let pending: Vec<&CommentThread> = threads
            .iter()
            .filter(|th| thread_has_unsent_owner_comment(th))
            .collect();
        if pending.is_empty() {
            return;
        }
        let Some(session_idx) = self.resolve_live_artifact_session_idx(&detail) else {
            self.live_artifacts.action_error = Some("session_not_started".into());
            cx.notify();
            return;
        };
        let Some(session_id) = self
            .sessions
            .get(session_idx)
            .and_then(|s| s.live.session_key())
            .map(str::to_owned)
        else {
            self.live_artifacts.action_error = Some("session_not_started".into());
            cx.notify();
            return;
        };

        let prompt = format_comments_for_session(&detail.summary.id, &detail.title, &pending);
        let thread_ids: Vec<String> = pending.iter().map(|t| t.id.clone()).collect();
        let sent_comments: Vec<Value> = pending
            .iter()
            .map(|t| {
                let comments: Vec<Value> = t
                    .comments
                    .iter()
                    .filter(|c| is_unsent_owner_comment(t, c))
                    .map(|c| json!({ "n": c.n, "createdAt": c.created_at }))
                    .collect();
                json!({ "threadId": t.id, "comments": comments })
            })
            .collect();

        let row_id = self.active;
        let mut payload = serde_json::Map::new();
        payload.insert("action".into(), json!("markSent"));
        payload.insert("id".into(), json!(detail.summary.id));
        payload.insert("threadIds".into(), json!(thread_ids));
        payload.insert("sessionId".into(), json!(session_id));
        if !sent_comments.is_empty() {
            payload.insert("sentComments".into(), Value::Array(sent_comments));
        }
        if let Some(token) = self.send_service("artifacts", row_id, Value::Object(payload), cx) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::MarkSent {
                    id: detail.summary.id,
                },
            });
            self.live_artifacts.action_error = None;
            self.open_session(session_idx, window, cx);
            let existing = self.composer.value(cx);
            let next_draft = if existing.trim().is_empty() {
                prompt
            } else {
                format!("{existing}\n\n{prompt}")
            };
            self.composer.set_value(next_draft, window, cx);
            cx.notify();
        }
    }
}
