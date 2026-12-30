//! N-API bindings for the Rust live desktop send acknowledgement and recovery state machine.

use kettu_host_core::send_recovery::{
    BeginSendOutcome, ConfirmCheckOutcome, DispatchReadyStatus, RemoteFailureAction,
    RequestErrorAction, RequestPlan, RestoreCompleteOutcome, SendMethod, SendRecoveryState,
    rejects_unarchive,
};
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

fn id_to_js(id: u64) -> i64 {
    i64::try_from(id).unwrap_or(i64::MAX)
}

fn ids_to_js(ids: Vec<u64>) -> Vec<i64> {
    ids.into_iter().map(id_to_js).collect()
}

fn js_to_id(id: i64) -> Option<u64> {
    if id <= 0 { None } else { Some(id as u64) }
}

/// Classifies whether an `invalid_params` RPC error explicitly rejects the `unarchive` field.
#[napi]
pub fn send_recovery_rejects_unarchive(code: Option<String>, message: Option<String>) -> bool {
    rejects_unarchive(code.as_deref(), message.as_deref())
}

#[napi(object)]
pub struct SendRecoveryBeginInput {
    pub remote: bool,
    pub method: String,
    pub row: i64,
    pub has_restore: bool,
    pub scope: Option<String>,
    pub message_fp: Option<String>,
    pub options_fp: Option<String>,
    pub candidate_request_id: Option<String>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SendRecoveryBeginResult {
    pub status: String,
    pub send_id: Option<i64>,
    pub request_id: Option<String>,
    pub reused_attempt_id: Option<i64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SendRecoveryDispatchResult {
    pub status: String,
    pub first: bool,
    pub request_id: Option<String>,
    pub abort_attempt_ids: Vec<i64>,
    pub drop_content_attempt_ids: Vec<i64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SendRecoveryFailureResult {
    pub action: String,
    pub reinserted_attempt_id: Option<i64>,
    pub attempt_id: Option<i64>,
    pub request_id: Option<String>,
    pub first_wait_ms: Option<u32>,
    pub grace_ms: Option<u32>,
    pub abort_attempt_ids: Vec<i64>,
    pub drop_content_attempt_ids: Vec<i64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SendRecoveryConfirmResult {
    pub action: String,
    pub wait_ms: Option<u32>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SendRecoveryRecoverResult {
    pub accepted: bool,
    pub abort_attempt_ids: Vec<i64>,
    pub drop_content_attempt_ids: Vec<i64>,
}

#[napi(object, object_from_js = false, use_nullable = true)]
pub struct SendRecoveryCloseResult {
    pub abort_attempt_ids: Vec<i64>,
    pub drop_content_attempt_ids: Vec<i64>,
}

#[napi]
pub struct NativeSendRecovery {
    inner: SendRecoveryState,
}

#[napi]
impl NativeSendRecovery {
    #[napi(constructor)]
    pub fn new(max_kept: Option<u32>) -> Result<Self> {
        let inner = match max_kept {
            Some(limit) => {
                SendRecoveryState::with_max_kept(limit as usize).map_err(Error::from_reason)?
            }
            None => SendRecoveryState::new(),
        };
        Ok(Self { inner })
    }

    #[napi]
    pub fn can_sleep(&self) -> bool {
        self.inner.can_sleep()
    }

    #[napi]
    pub fn stop_watching(&mut self, row: i64) -> Vec<i64> {
        ids_to_js(self.inner.stop_watching(row))
    }

    #[napi]
    pub fn close(&mut self) -> SendRecoveryCloseResult {
        let cleanup = self.inner.close();
        SendRecoveryCloseResult {
            abort_attempt_ids: ids_to_js(cleanup.abort_attempt_ids),
            drop_content_attempt_ids: ids_to_js(cleanup.drop_content_attempt_ids),
        }
    }

    #[napi]
    pub fn begin_send(&mut self, input: SendRecoveryBeginInput) -> Result<SendRecoveryBeginResult> {
        let method = SendMethod::parse(&input.method).map_err(Error::from_reason)?;
        let outcome = self
            .inner
            .begin_send(
                input.remote,
                method,
                input.row,
                input.has_restore,
                input.scope,
                input.message_fp,
                input.options_fp,
                input.candidate_request_id,
            )
            .map_err(Error::from_reason)?;

        Ok(match outcome {
            BeginSendOutcome::Busy => SendRecoveryBeginResult {
                status: "busy".to_string(),
                send_id: None,
                request_id: None,
                reused_attempt_id: None,
            },
            BeginSendOutcome::Local { send_id } => SendRecoveryBeginResult {
                status: "local".to_string(),
                send_id: Some(id_to_js(send_id)),
                request_id: None,
                reused_attempt_id: None,
            },
            BeginSendOutcome::Remote {
                send_id,
                request_id,
                reused_attempt_id,
            } => SendRecoveryBeginResult {
                status: "remote".to_string(),
                send_id: Some(id_to_js(send_id)),
                request_id: Some(request_id),
                reused_attempt_id: reused_attempt_id.map(id_to_js),
            },
        })
    }

    #[napi]
    pub fn can_restore(&self, send_id: i64, current: bool) -> bool {
        js_to_id(send_id).is_some_and(|id| self.inner.can_restore(id, current))
    }

    #[napi]
    pub fn on_dispatch_ready(
        &mut self,
        send_id: i64,
        current: bool,
    ) -> Result<SendRecoveryDispatchResult> {
        let id = js_to_id(send_id).ok_or_else(|| Error::from_reason("Invalid send id"))?;
        let outcome = self
            .inner
            .on_dispatch_ready(id, current)
            .map_err(Error::from_reason)?;
        let (status, first, request_id) = match outcome.status {
            DispatchReadyStatus::SessionClosed => ("session_closed", false, None),
            DispatchReadyStatus::AlreadyConfirmed => ("already_confirmed", false, None),
            DispatchReadyStatus::Issue { first, request_id } => ("issue", first, Some(request_id)),
        };
        Ok(SendRecoveryDispatchResult {
            status: status.to_string(),
            first,
            request_id,
            abort_attempt_ids: ids_to_js(outcome.abort_attempt_ids),
            drop_content_attempt_ids: ids_to_js(outcome.drop_content_attempt_ids),
        })
    }

    #[napi]
    pub fn plan_request(
        &mut self,
        send_id: i64,
        first: bool,
        has_unarchive: bool,
        current: bool,
    ) -> String {
        let plan = js_to_id(send_id)
            .map(|id| self.inner.plan_request(id, first, has_unarchive, current))
            .unwrap_or(RequestPlan::SessionClosed);
        match plan {
            RequestPlan::SessionClosed => "session_closed",
            RequestPlan::SendOriginal => "send_original",
            RequestPlan::SendPlain => "send_plain",
        }
        .to_string()
    }

    #[napi]
    pub fn on_request_error(
        &mut self,
        send_id: i64,
        error_code: Option<String>,
        error_message: Option<String>,
        current: bool,
    ) -> String {
        let action = js_to_id(send_id)
            .map(|id| {
                self.inner.on_request_error(
                    id,
                    error_code.as_deref(),
                    error_message.as_deref(),
                    current,
                )
            })
            .unwrap_or(RequestErrorAction::Rethrow);
        match action {
            RequestErrorAction::Rethrow => "rethrow",
            RequestErrorAction::RestoreAndRetry => "restore_and_retry",
        }
        .to_string()
    }

    #[napi]
    pub fn on_restore_complete(&mut self, send_id: i64, current: bool) -> String {
        let outcome = js_to_id(send_id)
            .map(|id| self.inner.on_restore_complete(id, current))
            .unwrap_or(RestoreCompleteOutcome::SessionClosed);
        match outcome {
            RestoreCompleteOutcome::SessionClosed => "session_closed",
            RestoreCompleteOutcome::SendPlain => "send_plain",
        }
        .to_string()
    }

    #[napi]
    pub fn on_remote_failure(
        &mut self,
        send_id: i64,
        error_code: Option<String>,
        error_message: Option<String>,
        is_preview_error: bool,
        current: bool,
    ) -> Result<SendRecoveryFailureResult> {
        let id = js_to_id(send_id).ok_or_else(|| Error::from_reason("Invalid send id"))?;
        let outcome = self
            .inner
            .on_remote_failure(
                id,
                error_code.as_deref(),
                error_message.as_deref(),
                is_preview_error,
                current,
            )
            .map_err(Error::from_reason)?;

        let abort_attempt_ids = ids_to_js(outcome.abort_attempt_ids);
        let drop_content_attempt_ids = ids_to_js(outcome.drop_content_attempt_ids);

        Ok(match outcome.action {
            RemoteFailureAction::Throw {
                reinserted_attempt_id,
            } => SendRecoveryFailureResult {
                action: "throw".to_string(),
                reinserted_attempt_id: reinserted_attempt_id.map(id_to_js),
                attempt_id: None,
                request_id: None,
                first_wait_ms: None,
                grace_ms: None,
                abort_attempt_ids,
                drop_content_attempt_ids,
            },
            RemoteFailureAction::UnansweredNoWatch => SendRecoveryFailureResult {
                action: "unanswered".to_string(),
                reinserted_attempt_id: None,
                attempt_id: None,
                request_id: None,
                first_wait_ms: None,
                grace_ms: None,
                abort_attempt_ids,
                drop_content_attempt_ids,
            },
            RemoteFailureAction::Watch {
                attempt_id,
                request_id,
                first_wait_ms,
                grace_ms,
            } => SendRecoveryFailureResult {
                action: "watch".to_string(),
                reinserted_attempt_id: None,
                attempt_id: Some(id_to_js(attempt_id)),
                request_id: Some(request_id),
                first_wait_ms: Some(first_wait_ms),
                grace_ms: Some(grace_ms),
                abort_attempt_ids,
                drop_content_attempt_ids,
            },
        })
    }

    #[napi]
    pub fn can_check_confirm(&mut self, attempt_id: i64, current: bool) -> bool {
        js_to_id(attempt_id).is_some_and(|id| self.inner.can_check_confirm(id, current))
    }

    #[napi]
    pub fn on_confirm_check(
        &mut self,
        attempt_id: i64,
        sent: bool,
        error_code: Option<String>,
        current: bool,
    ) -> SendRecoveryConfirmResult {
        let Some(id) = js_to_id(attempt_id) else {
            return SendRecoveryConfirmResult {
                action: "stop".to_string(),
                wait_ms: None,
            };
        };
        match self
            .inner
            .on_confirm_check(id, sent, error_code.as_deref(), current)
        {
            ConfirmCheckOutcome::Stop => SendRecoveryConfirmResult {
                action: "stop".to_string(),
                wait_ms: None,
            },
            ConfirmCheckOutcome::Wait { wait_ms } => SendRecoveryConfirmResult {
                action: "wait".to_string(),
                wait_ms: Some(wait_ms),
            },
            ConfirmCheckOutcome::ConfirmedLate => SendRecoveryConfirmResult {
                action: "confirmed_late".to_string(),
                wait_ms: None,
            },
            ConfirmCheckOutcome::RecoverPrompt => SendRecoveryConfirmResult {
                action: "recover_prompt".to_string(),
                wait_ms: None,
            },
            ConfirmCheckOutcome::RecoverReplay => SendRecoveryConfirmResult {
                action: "recover_replay".to_string(),
                wait_ms: None,
            },
        }
    }

    #[napi]
    pub fn on_grace_expired(&mut self, attempt_id: i64) {
        if let Some(id) = js_to_id(attempt_id) {
            self.inner.on_grace_expired(id);
        }
    }

    #[napi]
    pub fn on_recovered(&mut self, attempt_id: i64, current: bool) -> SendRecoveryRecoverResult {
        let Some(id) = js_to_id(attempt_id) else {
            return SendRecoveryRecoverResult {
                accepted: false,
                abort_attempt_ids: Vec::new(),
                drop_content_attempt_ids: Vec::new(),
            };
        };
        let outcome = self.inner.on_recovered(id, current);
        SendRecoveryRecoverResult {
            accepted: outcome.accepted,
            abort_attempt_ids: ids_to_js(outcome.abort_attempt_ids),
            drop_content_attempt_ids: ids_to_js(outcome.drop_content_attempt_ids),
        }
    }

    #[napi]
    pub fn finish_send(&mut self, send_id: i64) {
        if let Some(id) = js_to_id(send_id) {
            self.inner.finish_send(id);
        }
    }
}
