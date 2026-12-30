//! N-API bindings for the pure-Rust queued turn dispatch state machine.

use kettu_host_core::turn_dispatch::{
    AvailabilityInput, DispatchAction, DispatchError, ExpiryInput, HelpersAndContextInput,
    PreflightInput, RoutingInput, SessionStatus, TurnDispatchMachine,
};
use napi::Status;
use napi::bindgen_prelude::{Error, Result};
use napi_derive::napi;

#[napi(object, object_to_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeTurnDispatchPreflight {
    pub restart_holds_turns: bool,
    pub stopped: bool,
    pub runs_held: bool,
    pub live_current: bool,
    pub applying_pending_switch: bool,
    pub has_active_transition: bool,
    pub teardown_pending: bool,
    pub has_sending_steer: bool,
    pub is_subagent: bool,
    pub direct_promptable_swarm_worker: bool,
    pub agent_registered: bool,
    pub status: String,
    pub queue_len: u32,
    pub queue_paused: bool,
    pub waits_for_worktree: bool,
    pub plugin_routing_waiting: bool,
}

#[napi(object, object_to_js = false, use_nullable = true)]
#[derive(Debug, Clone)]
pub struct NativeTurnDispatchHelpersContext {
    pub waits_for_helpers: bool,
    pub first_text_prefix: Option<String>,
    pub usage_used: Option<f64>,
    pub usage_size: Option<f64>,
    pub usage_pending: bool,
}

#[napi(object, object_from_js = false, use_nullable = true)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTurnDispatchStep {
    pub action: String,
    pub stop_reason: Option<String>,
    pub chosen: bool,
    pub drop_count: u32,
    pub next_index: u32,
    pub rest_from_index: u32,
    pub keep_from_index: u32,
    pub persist_trimmed_queue: bool,
    pub clear_queue_paused: bool,
}

impl NativeTurnDispatchStep {
    fn from_action(action: DispatchAction) -> Self {
        let mut step = Self {
            action: action.kind_str().to_string(),
            stop_reason: None,
            chosen: false,
            drop_count: 0,
            next_index: 0,
            rest_from_index: 0,
            keep_from_index: 0,
            persist_trimmed_queue: false,
            clear_queue_paused: false,
        };
        match action {
            DispatchAction::Stop(reason) => {
                step.stop_reason = Some(reason.as_str().to_string());
            }
            DispatchAction::MarkRestartSendNext => {
                step.chosen = true;
            }
            DispatchAction::RunPreSendSwitch { chosen } | DispatchAction::CapBotChat { chosen } => {
                step.chosen = chosen;
            }
            DispatchAction::DropAllAndClear { drop_count } => {
                step.drop_count = drop_count;
                step.clear_queue_paused = true;
            }
            DispatchAction::NeedHelpersAndContext {
                drop_count,
                next_index,
            } => {
                step.drop_count = drop_count;
                step.next_index = next_index;
            }
            DispatchAction::WaitForHelpers {
                persist_trimmed_queue,
                keep_from_index,
            } => {
                step.persist_trimmed_queue = persist_trimmed_queue;
                step.keep_from_index = keep_from_index;
            }
            DispatchAction::StartAutoCompact {
                persist_trimmed_queue,
                keep_from_index,
                chosen,
            } => {
                step.persist_trimmed_queue = persist_trimmed_queue;
                step.keep_from_index = keep_from_index;
                step.chosen = chosen;
            }
            DispatchAction::PrepareDelivery {
                next_index,
                rest_from_index,
                clear_queue_paused,
            } => {
                step.next_index = next_index;
                step.rest_from_index = rest_from_index;
                step.clear_queue_paused = clear_queue_paused;
            }
            DispatchAction::NeedRouting
            | DispatchAction::NeedAvailability
            | DispatchAction::NeedExpiry
            | DispatchAction::NeedAutoCompact
            | DispatchAction::Redrain
            | DispatchAction::SendQueued => {}
        }
        step
    }
}

fn map_dispatch_error(err: DispatchError) -> Error {
    match err {
        DispatchError::InvalidPhase => Error::new(Status::GenericFailure, err.message()),
        DispatchError::InvalidQueueIndex => Error::new(Status::InvalidArg, err.message()),
    }
}

#[napi]
pub struct NativeTurnDispatch {
    inner: TurnDispatchMachine,
}

#[napi]
impl NativeTurnDispatch {
    #[napi(constructor)]
    pub fn new(chosen: bool) -> Self {
        Self {
            inner: TurnDispatchMachine::new(chosen),
        }
    }

    #[napi]
    pub fn submit_preflight(
        &mut self,
        input: NativeTurnDispatchPreflight,
    ) -> Result<NativeTurnDispatchStep> {
        let preflight = PreflightInput {
            restart_holds_turns: input.restart_holds_turns,
            stopped: input.stopped,
            runs_held: input.runs_held,
            live_current: input.live_current,
            applying_pending_switch: input.applying_pending_switch,
            has_active_transition: input.has_active_transition,
            teardown_pending: input.teardown_pending,
            has_sending_steer: input.has_sending_steer,
            is_subagent: input.is_subagent,
            direct_promptable_swarm_worker: input.direct_promptable_swarm_worker,
            agent_registered: input.agent_registered,
            status: SessionStatus::parse(&input.status),
            queue_len: input.queue_len,
            queue_paused: input.queue_paused,
            waits_for_worktree: input.waits_for_worktree,
            plugin_routing_waiting: input.plugin_routing_waiting,
        };
        let action = self
            .inner
            .submit_preflight(&preflight)
            .map_err(map_dispatch_error)?;
        Ok(NativeTurnDispatchStep::from_action(action))
    }

    #[napi]
    pub fn submit_routing(
        &mut self,
        pre_send_switch: bool,
        routes_next: bool,
    ) -> Result<NativeTurnDispatchStep> {
        let action = self
            .inner
            .submit_routing(RoutingInput {
                pre_send_switch,
                routes_next,
            })
            .map_err(map_dispatch_error)?;
        Ok(NativeTurnDispatchStep::from_action(action))
    }

    #[napi]
    pub fn submit_availability(
        &mut self,
        agent_disabled: bool,
        chat_above_ceiling: bool,
    ) -> Result<NativeTurnDispatchStep> {
        let action = self
            .inner
            .submit_availability(AvailabilityInput {
                agent_disabled,
                chat_above_ceiling,
            })
            .map_err(map_dispatch_error)?;
        Ok(NativeTurnDispatchStep::from_action(action))
    }

    #[napi]
    pub fn submit_expiry(
        &mut self,
        first_due_index: Option<u32>,
    ) -> Result<NativeTurnDispatchStep> {
        let action = self
            .inner
            .submit_expiry(ExpiryInput { first_due_index })
            .map_err(map_dispatch_error)?;
        Ok(NativeTurnDispatchStep::from_action(action))
    }

    #[napi]
    pub fn submit_helpers_and_context(
        &mut self,
        input: NativeTurnDispatchHelpersContext,
    ) -> Result<NativeTurnDispatchStep> {
        let obs = HelpersAndContextInput {
            waits_for_helpers: input.waits_for_helpers,
            first_text_prefix: input.first_text_prefix.as_deref(),
            usage_used: input.usage_used,
            usage_size: input.usage_size,
            usage_pending: input.usage_pending,
        };
        let action = self
            .inner
            .submit_helpers_and_context(&obs)
            .map_err(map_dispatch_error)?;
        Ok(NativeTurnDispatchStep::from_action(action))
    }

    #[napi]
    pub fn submit_auto_compact(
        &mut self,
        can_auto_compact: bool,
    ) -> Result<NativeTurnDispatchStep> {
        let action = self
            .inner
            .submit_auto_compact(can_auto_compact)
            .map_err(map_dispatch_error)?;
        Ok(NativeTurnDispatchStep::from_action(action))
    }

    #[napi]
    pub fn submit_delivery_gate(&mut self, refused_unheld: bool) -> Result<NativeTurnDispatchStep> {
        let action = self
            .inner
            .submit_delivery_gate(refused_unheld)
            .map_err(map_dispatch_error)?;
        Ok(NativeTurnDispatchStep::from_action(action))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kettu_host_core::turn_dispatch::StopReason;

    #[test]
    fn step_projection_preserves_action_fields() {
        let stop = NativeTurnDispatchStep::from_action(DispatchAction::Stop(
            StopReason::PluginRoutingWaiting,
        ));
        assert_eq!(stop.action, "stop");
        assert_eq!(stop.stop_reason.as_deref(), Some("plugin_routing_waiting"));

        let compact = NativeTurnDispatchStep::from_action(DispatchAction::StartAutoCompact {
            persist_trimmed_queue: true,
            keep_from_index: 2,
            chosen: true,
        });
        assert_eq!(compact.action, "start_auto_compact");
        assert!(compact.persist_trimmed_queue);
        assert_eq!(compact.keep_from_index, 2);
        assert!(compact.chosen);

        let delivery = NativeTurnDispatchStep::from_action(DispatchAction::PrepareDelivery {
            next_index: 1,
            rest_from_index: 2,
            clear_queue_paused: true,
        });
        assert_eq!(delivery.action, "prepare_delivery");
        assert_eq!(delivery.next_index, 1);
        assert_eq!(delivery.rest_from_index, 2);
        assert!(delivery.clear_queue_paused);
    }

    #[test]
    fn error_mapping_uses_expected_status_and_safe_message() {
        let phase_err = map_dispatch_error(DispatchError::InvalidPhase);
        assert_eq!(phase_err.status, Status::GenericFailure);
        assert_eq!(phase_err.reason, "Invalid turn dispatch state transition");

        let index_err = map_dispatch_error(DispatchError::InvalidQueueIndex);
        assert_eq!(index_err.status, Status::InvalidArg);
        assert_eq!(index_err.reason, "Invalid turn dispatch queue index");
    }
}
