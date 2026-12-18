//! Live review cards state, host service responses, and interaction handlers
//! for GPUI `--live` mode (`review` service).
use std::collections::{HashMap, HashSet};

use gpui::{Context, Window};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Workbench;

mod view;
pub(crate) use view::{RenderOpts, render_card};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewKind {
    SettingsChange,
    Memory,
    RoutineChange,
    BotChange,
    ProjectMcp,
    McpChange,
    ExtensionChange,
    Artifact,
    ProjectHooks,
    BotTargetAccess,
    BotSshAccess,
    SshAccess,
    SshExec,
    SshAlert,
    MarketPublish,
    BotChannelReply,
    BotDelivery,
    BotWorkRequest,
    Git,
    Takeover,
    TaskDelivery,
    BotHandoff,
    BotDispatch,
    BotEvent,
    RemoteDelegation,
    PluginDenial,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewStatus {
    Pending,
    Applied,
    Undone,
    Declined,
    Expired,
    Ended,
    Failed,
    Info,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewRisk {
    Info,
    Caution,
    High,
    #[serde(other)]
    Unknown,
}

fn default_risk() -> ReviewRisk {
    ReviewRisk::Info
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewDecision {
    Change,
    Keep,
    Remember,
    Skip,
    Confirm,
    Decline,
    Use,
    All,
    Undo,
    Open,
}

impl ReviewDecision {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Change => "change",
            Self::Keep => "keep",
            Self::Remember => "remember",
            Self::Skip => "skip",
            Self::Confirm => "confirm",
            Self::Decline => "decline",
            Self::Use => "use",
            Self::All => "all",
            Self::Undo => "undo",
            Self::Open => "open",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewActionStyle {
    Primary,
    Secondary,
    Danger,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReviewUnsupported {
    UnsupportedKind,
    IncompleteScope,
    LegacyClosed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewAction {
    pub id: ReviewDecision,
    pub style: ReviewActionStyle,
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct ReviewRow {
    pub label: String,
    pub value: String,
    #[serde(default)]
    pub before: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub mono: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Review {
    pub kind: ReviewKind,
    pub status: ReviewStatus,
    pub digest: String,
    #[serde(default = "default_risk")]
    pub risk: ReviewRisk,
    #[serde(default)]
    pub op: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub rows: Vec<ReviewRow>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub actions: Vec<ReviewAction>,
    #[serde(default)]
    pub unsupported: Option<ReviewUnsupported>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InFlight {
    row_id: usize,
    anchor: String,
    digest: String,
    decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CardError {
    pub digest: String,
    pub code: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ArmedConfirm {
    pub digest: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AwaitingSync {
    pub digest: String,
    pub decision: ReviewDecision,
}

#[derive(Clone, Debug)]
pub(crate) struct ReviewDecisionRequest {
    pub session_ix: usize,
    pub msg_ix: usize,
    pub anchor: String,
    pub digest: String,
    pub decision: ReviewDecision,
    pub confirmed: bool,
}

#[derive(Default)]
pub(crate) struct State {
    in_flight: HashMap<u32, InFlight>,
    armed: HashMap<(usize, String), ArmedConfirm>,
    errors: HashMap<(usize, String), CardError>,
    awaiting_sync: HashMap<(usize, String), AwaitingSync>,
    expanded_previews: HashSet<(usize, String)>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewResponse {
    ok: bool,
    anchor: String,
    decision: ReviewDecision,
    digest: String,
    #[serde(default)]
    open_artifact_id: Option<String>,
}

fn is_valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl State {
    pub(super) fn is_in_flight(&self, row_id: usize, anchor: &str, digest: &str) -> bool {
        self.in_flight
            .values()
            .any(|item| item.row_id == row_id && item.anchor == anchor && item.digest == digest)
    }

    pub(super) fn armed_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<ReviewDecision> {
        self.armed
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| item.decision)
    }

    pub(super) fn error_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<&CardError> {
        self.errors
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
    }

    pub(super) fn awaiting_for(
        &self,
        row_id: usize,
        anchor: &str,
        digest: &str,
    ) -> Option<ReviewDecision> {
        self.awaiting_sync
            .get(&(row_id, anchor.to_owned()))
            .filter(|item| item.digest == digest)
            .map(|item| item.decision)
    }

    pub(super) fn preview_expanded(&self, row_id: usize, anchor: &str) -> bool {
        self.expanded_previews
            .contains(&(row_id, anchor.to_owned()))
    }

    fn apply_response(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
    ) -> Option<String> {
        if token == 0 {
            return None;
        }
        let pending = self.in_flight.remove(&token)?;
        if pending.row_id != id {
            return None;
        }
        let key = (id, pending.anchor.clone());
        self.armed.remove(&key);

        match result {
            Ok(value) => {
                let Ok(resp) = serde_json::from_value::<ReviewResponse>(value) else {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code: "request_failed".into(),
                            decision: pending.decision,
                        },
                    );
                    return None;
                };
                if !resp.ok
                    || resp.anchor != pending.anchor
                    || resp.digest != pending.digest
                    || resp.decision != pending.decision
                {
                    self.errors.insert(
                        key,
                        CardError {
                            digest: pending.digest,
                            code: "conflict".into(),
                            decision: pending.decision,
                        },
                    );
                    return None;
                }
                self.errors.remove(&key);
                if resp.decision == ReviewDecision::Open {
                    return resp.open_artifact_id.filter(|s| !s.trim().is_empty());
                }
                self.awaiting_sync.insert(
                    key,
                    AwaitingSync {
                        digest: pending.digest,
                        decision: pending.decision,
                    },
                );
                None
            }
            Err(code) => {
                self.awaiting_sync.remove(&key);
                self.errors.insert(
                    key,
                    CardError {
                        digest: pending.digest,
                        code,
                        decision: pending.decision,
                    },
                );
                None
            }
        }
    }
}

impl Workbench {
    pub(crate) fn arm_review_confirm(
        &mut self,
        session_ix: usize,
        anchor: String,
        digest: String,
        decision: ReviewDecision,
        cx: &mut Context<Self>,
    ) {
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }
        let key = (session_ix, anchor);
        self.live_review.errors.remove(&key);
        self.live_review
            .armed
            .insert(key, ArmedConfirm { digest, decision });
        cx.notify();
    }

    pub(crate) fn cancel_review_confirm(
        &mut self,
        session_ix: usize,
        anchor: &str,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor.to_owned());
        if self.live_review.armed.remove(&key).is_some() {
            cx.notify();
        }
    }

    pub(crate) fn toggle_review_preview(
        &mut self,
        session_ix: usize,
        anchor: String,
        cx: &mut Context<Self>,
    ) {
        let key = (session_ix, anchor);
        if !self.live_review.expanded_previews.remove(&key) {
            self.live_review.expanded_previews.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn send_review_decision(
        &mut self,
        req: ReviewDecisionRequest,
        cx: &mut Context<Self>,
    ) {
        let ReviewDecisionRequest {
            session_ix,
            msg_ix,
            anchor,
            digest,
            decision,
            confirmed,
        } = req;
        if self.live.is_none()
            || !self.services_ready()
            || session_ix != self.active
            || session_ix >= self.sessions.len()
            || !is_valid_hex64(&anchor)
            || !is_valid_hex64(&digest)
        {
            return;
        }
        // Re-verify the real anchor and current review digest at the clicked row before sending.
        let current_anchor = self
            .host
            .as_ref()
            .and_then(|host| host.message_anchor(session_ix, msg_ix));
        if current_anchor != Some(anchor.as_str()) {
            return;
        }
        let matches_action = self
            .sessions
            .get(session_ix)
            .and_then(|s| s.messages.get(msg_ix))
            .is_some_and(|msg| match msg {
                crate::Message::Tool {
                    info: Some(info), ..
                } => info.review.as_ref().is_some_and(|review| {
                    review.digest == digest
                        && review
                            .actions
                            .iter()
                            .any(|a| a.id == decision && (!a.confirm || confirmed))
                }),
                _ => false,
            });
        if !matches_action {
            return;
        }
        if self.live_review.is_in_flight(session_ix, &anchor, &digest) {
            return;
        }

        let payload = json!({
            "action": "decide",
            "anchor": anchor,
            "decision": decision.as_str(),
            "digest": digest,
            "confirmed": confirmed,
        });
        if let Some(token) = self.send_service("review", session_ix, payload, cx) {
            let key = (session_ix, anchor.clone());
            self.live_review.armed.remove(&key);
            self.live_review.errors.remove(&key);
            self.live_review.in_flight.insert(
                token,
                InFlight {
                    row_id: session_ix,
                    anchor,
                    digest,
                    decision,
                },
            );
            cx.notify();
        }
    }

    pub(crate) fn receive_review(
        &mut self,
        id: usize,
        token: u32,
        result: Result<Value, String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id >= self.sessions.len() {
            return;
        }
        let open_artifact_id = self.live_review.apply_response(id, token, result);
        if let Some(artifact_id) = open_artifact_id
            && self.active == id
        {
            self.page = crate::Page::Artifacts;
            self.open_live_artifact(artifact_id, cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    #[test]
    fn review_deserializes_wire_payload_and_unknown_variants_safely() {
        let digest = hex('a');
        let raw = json!({
            "kind": "settings_change",
            "status": "pending",
            "digest": digest,
            "risk": "high",
            "op": "change",
            "summary": "1 setting",
            "rows": [{
                "label": "Agent › Permission mode",
                "before": "Ask",
                "value": "Full access",
                "warning": "Runs commands without asking"
            }],
            "warning": "Sensitive setting",
            "actions": [
                { "id": "change", "style": "primary", "confirm": true },
                { "id": "keep", "style": "secondary" }
            ]
        });
        let parsed: Review = serde_json::from_value(raw).expect("valid review");
        assert_eq!(parsed.kind, ReviewKind::SettingsChange);
        assert_eq!(parsed.status, ReviewStatus::Pending);
        assert_eq!(parsed.risk, ReviewRisk::High);
        assert_eq!(parsed.rows.len(), 1);
        assert_eq!(parsed.actions.len(), 2);
        assert!(parsed.actions[0].confirm);
        assert!(!parsed.actions[1].confirm);

        let future = json!({
            "kind": "future_kind",
            "status": "future_status",
            "digest": hex('b'),
            "unsupported": "future_reason"
        });
        let parsed_future: Review = serde_json::from_value(future).expect("unknown variants");
        assert_eq!(parsed_future.kind, ReviewKind::Unknown);
        assert_eq!(parsed_future.status, ReviewStatus::Unknown);
        assert_eq!(parsed_future.unsupported, Some(ReviewUnsupported::Unknown));
    }

    #[test]
    fn state_verifies_token_row_and_digest_and_rejects_mismatched_results() {
        let anchor = hex('1');
        let digest = hex('2');
        let mut state = State::default();

        state.in_flight.insert(
            7,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Confirm,
            },
        );

        // Wrong row id must not apply or record awaiting_sync.
        assert_eq!(
            state.apply_response(
                1,
                7,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "confirm",
                    "digest": digest,
                }))
            ),
            None
        );
        assert!(state.awaiting_for(0, &anchor, &digest).is_none());

        // Valid response marks awaiting_sync for exact digest only.
        state.in_flight.insert(
            8,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Confirm,
            },
        );
        assert_eq!(
            state.apply_response(
                0,
                8,
                Ok(json!({
                    "ok": true,
                    "anchor": anchor,
                    "decision": "confirm",
                    "digest": digest,
                }))
            ),
            None
        );
        assert_eq!(
            state.awaiting_for(0, &anchor, &digest),
            Some(ReviewDecision::Confirm)
        );
        assert_eq!(state.awaiting_for(0, &anchor, &hex('9')), None);

        // Host failure records error bound to digest and clears awaiting_sync.
        state.in_flight.insert(
            9,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Undo,
            },
        );
        assert_eq!(state.apply_response(0, 9, Err("conflict".into())), None);
        assert_eq!(state.awaiting_for(0, &anchor, &digest), None);
        let err = state
            .error_for(0, &anchor, &digest)
            .expect("recorded error");
        assert_eq!(err.code, "conflict");
        assert_eq!(err.decision, ReviewDecision::Undo);
        assert!(state.error_for(0, &anchor, &hex('3')).is_none());

        // Open artifact returns open_artifact_id only when ok and bound fields match.
        state.in_flight.insert(
            10,
            InFlight {
                row_id: 0,
                anchor: anchor.clone(),
                digest: digest.clone(),
                decision: ReviewDecision::Open,
            },
        );
        let opened = state.apply_response(
            0,
            10,
            Ok(json!({
                "ok": true,
                "anchor": anchor,
                "decision": "open",
                "digest": digest,
                "openArtifactId": "art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3",
            })),
        );
        assert_eq!(opened.as_deref(), Some("art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3"));
    }
}
