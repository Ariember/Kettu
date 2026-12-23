//! Page runtime capabilities, permission consents (`artifacts.consent`, `artifacts.consents`,
//! `artifacts.revokeConsent`, `artifacts.runtime`), and live presence/writing state.
use gpui::Context;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Workbench,
    artifacts_live::{ActionKind, PendingAction, PendingRequest, State},
};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConsentAsk {
    pub(crate) request_id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) project: String,
    #[serde(default)]
    pub(crate) project_name: String,
    pub(crate) capability: String,
    #[serde(default)]
    pub(crate) agent: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConsentRow {
    pub(crate) artifact_id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) project: Option<String>,
    #[serde(default)]
    pub(crate) project_name: Option<String>,
    #[serde(default)]
    pub(crate) capabilities: Vec<String>,
    #[serde(default)]
    pub(crate) agent: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WritingPlace {
    pub(crate) place_kind: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActivitySession {
    #[serde(default)]
    pub(crate) agent_id: Option<String>,
    #[serde(default)]
    pub(crate) editing: bool,
    #[serde(default)]
    pub(crate) doing: Option<String>,
    #[serde(default)]
    pub(crate) page: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActivityClient {
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) page: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ArtifactActivity {
    pub(crate) viewers: usize,
    pub(crate) sessions: Vec<ActivitySession>,
    pub(crate) clients: Vec<ActivityClient>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConsentsPayload {
    rows: Vec<ConsentRow>,
}

impl State {
    pub(crate) fn push_consent_ask(&mut self, ask: ConsentAsk) {
        if !self
            .consent_asks
            .iter()
            .any(|existing| existing.request_id == ask.request_id)
        {
            self.consent_asks.push(ask);
        }
    }

    pub(crate) fn settle_consent_ask(&mut self, request_id: &str) {
        self.consent_asks.retain(|a| a.request_id != request_id);
    }

    pub(crate) fn apply_consents_response(
        &mut self,
        id: usize,
        token: u32,
        active: usize,
        result: Result<Value, String>,
    ) -> bool {
        let Some(pending) = self.consents_in_flight else {
            return false;
        };
        if pending.token != token || pending.row_id != id {
            return false;
        }
        self.consents_in_flight = None;
        if id != active {
            return false;
        }
        match result {
            Ok(val) => match serde_json::from_value::<ConsentsPayload>(val) {
                Ok(payload) => {
                    self.consents = payload.rows;
                    self.consents_loaded = true;
                    self.consents_error = None;
                }
                Err(_) => {
                    self.consents_error = Some("invalid_response".into());
                }
            },
            Err(code) => {
                self.consents_error = Some(code);
            }
        }
        true
    }
}

impl Workbench {
    pub(crate) fn request_live_artifact_consents(&mut self, cx: &mut Context<Self>) {
        if self.live.is_none()
            || !self.services_ready()
            || self.live_artifacts.consents_in_flight.is_some()
        {
            return;
        }
        let row_id = self.active;
        if let Some(token) =
            self.send_service("artifacts", row_id, json!({ "action": "consents" }), cx)
        {
            self.live_artifacts.consents_in_flight = Some(PendingRequest { token, row_id });
            self.live_artifacts.consents_error = None;
            cx.notify();
        }
    }

    pub(crate) fn answer_live_artifact_consent(
        &mut self,
        request_id: String,
        allow: bool,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "consent",
                "requestId": request_id,
                "allow": allow,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::Consent { request_id },
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }

    pub(crate) fn revoke_live_artifact_consent(
        &mut self,
        artifact_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.live_artifacts.is_action_busy() || !self.services_ready() {
            return;
        }
        let row_id = self.active;
        if let Some(token) = self.send_service(
            "artifacts",
            row_id,
            json!({
                "action": "revokeConsent",
                "id": artifact_id,
            }),
            cx,
        ) {
            self.live_artifacts.action_in_flight = Some(PendingAction {
                token,
                row_id,
                kind: ActionKind::RevokeConsent,
            });
            self.live_artifacts.action_error = None;
            cx.notify();
        }
    }
}
