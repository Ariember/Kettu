//! Pure state machine and dispatch policy for queued prompt turns (`drainQueue`).
//!
//! Node retains live objects, callbacks, and side effects; this module owns the
//! deterministic ordering of guards, routing/ceiling gates, queue-head expiry
//! accounting, helper waits, context-overflow auto-compact decisions, and
//! delivery/redrain state transitions.

use std::fmt;

/// Session lifecycle statuses parsed from untrusted host strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    Starting,
    AuthRequired,
    Ready,
    Running,
    AwaitingPermission,
    Failed,
    Closed,
    Unknown,
}

impl SessionStatus {
    /// Parses a session status string, failing closed to `Unknown` on unrecognized input.
    pub fn parse(raw: &str) -> Self {
        match raw {
            "starting" => Self::Starting,
            "auth_required" => Self::AuthRequired,
            "ready" => Self::Ready,
            "running" => Self::Running,
            "awaiting_permission" => Self::AwaitingPermission,
            "failed" => Self::Failed,
            "closed" => Self::Closed,
            _ => Self::Unknown,
        }
    }

    /// Mirrors `canSend(status)`: only `ready` and `closed` sessions can send prompts.
    pub const fn can_send(self) -> bool {
        matches!(self, Self::Ready | Self::Closed)
    }

    /// Statuses allowed to run pre-send account switch and plugin routing checks.
    pub const fn allows_pre_send_routing(self) -> bool {
        matches!(
            self,
            Self::Ready | Self::Closed | Self::AuthRequired | Self::Failed
        )
    }
}

/// Active phase of a `TurnDispatchMachine` run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    AwaitingPreflight,
    AwaitingRouting,
    AwaitingAvailability,
    AwaitingExpiry,
    AwaitingHelpersAndContext,
    AwaitingAutoCompact,
    AwaitingDeliveryGate,
    Done,
}

/// Exact reason a queued dispatch pass halted without starting a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    RestartHoldsTurns,
    Stopped,
    RunsHeld,
    NotLiveCurrent,
    ApplyingPendingSwitch,
    ActiveTransition,
    TeardownPending,
    SendingSteer,
    SubagentBlocked,
    AgentMissing,
    QueueEmpty,
    QueuePaused,
    StatusNotEligible,
    WaitsForWorktree,
    PluginRoutingWaiting,
    StatusNotSendable,
    AgentDisabled,
}

impl StopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RestartHoldsTurns => "restart_holds_turns",
            Self::Stopped => "stopped",
            Self::RunsHeld => "runs_held",
            Self::NotLiveCurrent => "not_live_current",
            Self::ApplyingPendingSwitch => "applying_pending_switch",
            Self::ActiveTransition => "active_transition",
            Self::TeardownPending => "teardown_pending",
            Self::SendingSteer => "sending_steer",
            Self::SubagentBlocked => "subagent_blocked",
            Self::AgentMissing => "agent_missing",
            Self::QueueEmpty => "queue_empty",
            Self::QueuePaused => "queue_paused",
            Self::StatusNotEligible => "status_not_eligible",
            Self::WaitsForWorktree => "waits_for_worktree",
            Self::PluginRoutingWaiting => "plugin_routing_waiting",
            Self::StatusNotSendable => "status_not_sendable",
            Self::AgentDisabled => "agent_disabled",
        }
    }
}

/// Protocol/input errors raised on invalid transitions or out-of-bounds indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchError {
    InvalidPhase,
    InvalidQueueIndex,
}

impl DispatchError {
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidPhase => "Invalid turn dispatch state transition",
            Self::InvalidQueueIndex => "Invalid turn dispatch queue index",
        }
    }
}

impl fmt::Display for DispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for DispatchError {}

/// Pure, side-effect-free preflight observations for a single dispatch pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreflightInput {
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
    pub status: SessionStatus,
    pub queue_len: u32,
    pub queue_paused: bool,
    pub waits_for_worktree: bool,
    pub plugin_routing_waiting: bool,
}

/// Lazy at-limit pre-send switch and plugin routing observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoutingInput {
    pub pre_send_switch: bool,
    pub routes_next: bool,
}

/// Lazy agent-disabled and bot chat ceiling observations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvailabilityInput {
    pub agent_disabled: bool,
    pub chat_above_ceiling: bool,
}

/// Result of lazily scanning the queue head for the first non-expired prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpiryInput {
    pub first_due_index: Option<u32>,
}

/// Observations evaluated after expired head items are dropped.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HelpersAndContextInput<'a> {
    pub waits_for_helpers: bool,
    /// Leading slice of the candidate prompt's first text block, if any.
    pub first_text_prefix: Option<&'a str>,
    pub usage_used: Option<f64>,
    pub usage_size: Option<f64>,
    pub usage_pending: bool,
}

/// Next effect or lazy observation required by the dispatch state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchAction {
    Stop(StopReason),
    MarkRestartSendNext,
    NeedRouting,
    RunPreSendSwitch {
        chosen: bool,
    },
    NeedAvailability,
    CapBotChat {
        chosen: bool,
    },
    NeedExpiry,
    DropAllAndClear {
        drop_count: u32,
    },
    NeedHelpersAndContext {
        drop_count: u32,
        next_index: u32,
    },
    WaitForHelpers {
        persist_trimmed_queue: bool,
        keep_from_index: u32,
    },
    NeedAutoCompact,
    StartAutoCompact {
        persist_trimmed_queue: bool,
        keep_from_index: u32,
        chosen: bool,
    },
    PrepareDelivery {
        next_index: u32,
        rest_from_index: u32,
        clear_queue_paused: bool,
    },
    Redrain,
    SendQueued,
}

impl DispatchAction {
    pub const fn kind_str(self) -> &'static str {
        match self {
            Self::Stop(_) => "stop",
            Self::MarkRestartSendNext => "mark_restart_send_next",
            Self::NeedRouting => "need_routing",
            Self::RunPreSendSwitch { .. } => "run_pre_send_switch",
            Self::NeedAvailability => "need_availability",
            Self::CapBotChat { .. } => "cap_bot_chat",
            Self::NeedExpiry => "need_expiry",
            Self::DropAllAndClear { .. } => "drop_all_and_clear",
            Self::NeedHelpersAndContext { .. } => "need_helpers_and_context",
            Self::WaitForHelpers { .. } => "wait_for_helpers",
            Self::NeedAutoCompact => "need_auto_compact",
            Self::StartAutoCompact { .. } => "start_auto_compact",
            Self::PrepareDelivery { .. } => "prepare_delivery",
            Self::Redrain => "redrain",
            Self::SendQueued => "send_queued",
        }
    }
}

/// Deterministic state machine driving one `drainQueue(live, chosen)` invocation,
/// including iterative re-drain passes after unheld webhook refusals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnDispatchMachine {
    phase: Phase,
    chosen: bool,
    status: SessionStatus,
    queue_len: u32,
    dropped_count: u32,
    next_index: u32,
    remaining_len: u32,
    redrain_count: u32,
}

impl TurnDispatchMachine {
    pub const fn new(chosen: bool) -> Self {
        Self {
            phase: Phase::AwaitingPreflight,
            chosen,
            status: SessionStatus::Unknown,
            queue_len: 0,
            dropped_count: 0,
            next_index: 0,
            remaining_len: 0,
            redrain_count: 0,
        }
    }

    pub const fn phase(&self) -> Phase {
        self.phase
    }

    pub const fn chosen(&self) -> bool {
        self.chosen
    }

    pub const fn redrain_count(&self) -> u32 {
        self.redrain_count
    }

    /// Evaluates restart hold, lifecycle/host guards, subagent/agent gates,
    /// queue/pause/status/worktree eligibility, and pending plugin routing.
    pub fn submit_preflight(
        &mut self,
        input: &PreflightInput,
    ) -> Result<DispatchAction, DispatchError> {
        if self.phase != Phase::AwaitingPreflight {
            return Err(DispatchError::InvalidPhase);
        }

        if input.restart_holds_turns {
            self.phase = Phase::Done;
            return Ok(if self.chosen {
                DispatchAction::MarkRestartSendNext
            } else {
                DispatchAction::Stop(StopReason::RestartHoldsTurns)
            });
        }

        let stop_reason = if input.stopped {
            Some(StopReason::Stopped)
        } else if input.runs_held {
            Some(StopReason::RunsHeld)
        } else if !input.live_current {
            Some(StopReason::NotLiveCurrent)
        } else if input.applying_pending_switch {
            Some(StopReason::ApplyingPendingSwitch)
        } else if input.has_active_transition {
            Some(StopReason::ActiveTransition)
        } else if input.teardown_pending {
            Some(StopReason::TeardownPending)
        } else if input.has_sending_steer {
            Some(StopReason::SendingSteer)
        } else if input.is_subagent && !input.direct_promptable_swarm_worker {
            Some(StopReason::SubagentBlocked)
        } else if !input.agent_registered {
            Some(StopReason::AgentMissing)
        } else if input.queue_len == 0 {
            Some(StopReason::QueueEmpty)
        } else if input.queue_paused && !self.chosen {
            Some(StopReason::QueuePaused)
        } else if !input.status.allows_pre_send_routing() {
            Some(StopReason::StatusNotEligible)
        } else if input.waits_for_worktree {
            Some(StopReason::WaitsForWorktree)
        } else if input.plugin_routing_waiting {
            Some(StopReason::PluginRoutingWaiting)
        } else {
            None
        };

        if let Some(reason) = stop_reason {
            self.phase = Phase::Done;
            return Ok(DispatchAction::Stop(reason));
        }

        self.status = input.status;
        self.queue_len = input.queue_len;
        self.phase = Phase::AwaitingRouting;
        Ok(DispatchAction::NeedRouting)
    }

    /// Evaluates pre-send at-limit switch / plugin routing and enforces `canSend(status)`.
    pub fn submit_routing(&mut self, input: RoutingInput) -> Result<DispatchAction, DispatchError> {
        if self.phase != Phase::AwaitingRouting {
            return Err(DispatchError::InvalidPhase);
        }

        if input.pre_send_switch || input.routes_next {
            self.phase = Phase::Done;
            return Ok(DispatchAction::RunPreSendSwitch {
                chosen: self.chosen,
            });
        }

        if !self.status.can_send() {
            self.phase = Phase::Done;
            return Ok(DispatchAction::Stop(StopReason::StatusNotSendable));
        }

        self.phase = Phase::AwaitingAvailability;
        Ok(DispatchAction::NeedAvailability)
    }

    /// Evaluates disabled-agent refusal and bot chat ceiling enforcement.
    pub fn submit_availability(
        &mut self,
        input: AvailabilityInput,
    ) -> Result<DispatchAction, DispatchError> {
        if self.phase != Phase::AwaitingAvailability {
            return Err(DispatchError::InvalidPhase);
        }

        if input.agent_disabled {
            self.phase = Phase::Done;
            return Ok(DispatchAction::Stop(StopReason::AgentDisabled));
        }

        if input.chat_above_ceiling {
            self.phase = Phase::Done;
            return Ok(DispatchAction::CapBotChat {
                chosen: self.chosen,
            });
        }

        self.phase = Phase::AwaitingExpiry;
        Ok(DispatchAction::NeedExpiry)
    }

    /// Computes dropped prefix count and next candidate index from lazy expiry scan.
    pub fn submit_expiry(&mut self, input: ExpiryInput) -> Result<DispatchAction, DispatchError> {
        if self.phase != Phase::AwaitingExpiry {
            return Err(DispatchError::InvalidPhase);
        }

        let Some(first_due) = input.first_due_index else {
            self.dropped_count = self.queue_len;
            self.phase = Phase::Done;
            return Ok(DispatchAction::DropAllAndClear {
                drop_count: self.queue_len,
            });
        };

        if first_due >= self.queue_len {
            return Err(DispatchError::InvalidQueueIndex);
        }

        self.dropped_count = first_due;
        self.next_index = first_due;
        self.remaining_len = self.queue_len - first_due - 1;
        self.phase = Phase::AwaitingHelpersAndContext;
        Ok(DispatchAction::NeedHelpersAndContext {
            drop_count: first_due,
            next_index: first_due,
        })
    }

    /// Evaluates outside-turn helper waits and context-window overflow gating.
    pub fn submit_helpers_and_context(
        &mut self,
        input: &HelpersAndContextInput<'_>,
    ) -> Result<DispatchAction, DispatchError> {
        if self.phase != Phase::AwaitingHelpersAndContext {
            return Err(DispatchError::InvalidPhase);
        }

        if input.waits_for_helpers {
            self.phase = Phase::Done;
            return Ok(DispatchAction::WaitForHelpers {
                persist_trimmed_queue: self.dropped_count > 0,
                keep_from_index: self.next_index,
            });
        }

        if !is_compact_command_text(input.first_text_prefix)
            && is_context_window_full(input.usage_used, input.usage_size, input.usage_pending)
        {
            self.phase = Phase::AwaitingAutoCompact;
            return Ok(DispatchAction::NeedAutoCompact);
        }

        self.enter_delivery_gate()
    }

    /// Resolves whether a full-context prompt starts an automatic `/compact` turn.
    pub fn submit_auto_compact(
        &mut self,
        can_auto_compact: bool,
    ) -> Result<DispatchAction, DispatchError> {
        if self.phase != Phase::AwaitingAutoCompact {
            return Err(DispatchError::InvalidPhase);
        }

        if can_auto_compact {
            self.phase = Phase::Done;
            return Ok(DispatchAction::StartAutoCompact {
                persist_trimmed_queue: self.dropped_count > 0,
                keep_from_index: self.next_index,
                chosen: self.chosen,
            });
        }

        self.enter_delivery_gate()
    }

    /// Completes delivery or transitions back to preflight with `chosen = false`
    /// when `refuseUnheld` dropped the popped prompt.
    pub fn submit_delivery_gate(
        &mut self,
        refused_unheld: bool,
    ) -> Result<DispatchAction, DispatchError> {
        if self.phase != Phase::AwaitingDeliveryGate {
            return Err(DispatchError::InvalidPhase);
        }

        if refused_unheld {
            self.phase = Phase::AwaitingPreflight;
            self.chosen = false;
            self.status = SessionStatus::Unknown;
            self.queue_len = 0;
            self.dropped_count = 0;
            self.next_index = 0;
            self.remaining_len = 0;
            self.redrain_count = self.redrain_count.saturating_add(1);
            return Ok(DispatchAction::Redrain);
        }

        self.phase = Phase::Done;
        Ok(DispatchAction::SendQueued)
    }

    fn enter_delivery_gate(&mut self) -> Result<DispatchAction, DispatchError> {
        self.phase = Phase::AwaitingDeliveryGate;
        Ok(DispatchAction::PrepareDelivery {
            next_index: self.next_index,
            rest_from_index: self.next_index.saturating_add(1),
            clear_queue_paused: self.remaining_len == 0,
        })
    }
}

/// Matches ECMAScript WhiteSpace + LineTerminator (`\s` in JS regular expressions).
fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// Mirrors `isCompactCommand(content)` (`/^\s*\/compact(?:\s|$)/i` on the first text block).
pub fn is_compact_command_text(first_text: Option<&str>) -> bool {
    let Some(text) = first_text else {
        return false;
    };
    let trimmed = text.trim_start_matches(is_js_whitespace);
    let Some(prefix) = trimmed.get(..8) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("/compact") {
        return false;
    }
    match trimmed[8..].chars().next() {
        None => true,
        Some(next) => is_js_whitespace(next),
    }
}

/// Mirrors `isContextWindowFull(usage)` (`!pending && finite(size) && size > 0 && finite(used) && used >= size`).
pub fn is_context_window_full(used: Option<f64>, size: Option<f64>, pending: bool) -> bool {
    if pending {
        return false;
    }
    let (Some(used), Some(size)) = (used, size) else {
        return false;
    };
    size.is_finite() && size > 0.0 && used.is_finite() && used >= size
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready_preflight() -> PreflightInput {
        PreflightInput {
            restart_holds_turns: false,
            stopped: false,
            runs_held: false,
            live_current: true,
            applying_pending_switch: false,
            has_active_transition: false,
            teardown_pending: false,
            has_sending_steer: false,
            is_subagent: false,
            direct_promptable_swarm_worker: false,
            agent_registered: true,
            status: SessionStatus::Ready,
            queue_len: 2,
            queue_paused: false,
            waits_for_worktree: false,
            plugin_routing_waiting: false,
        }
    }

    fn advance_to_expiry(chosen: bool, preflight: PreflightInput) -> TurnDispatchMachine {
        let mut m = TurnDispatchMachine::new(chosen);
        assert_eq!(
            m.submit_preflight(&preflight),
            Ok(DispatchAction::NeedRouting)
        );
        assert_eq!(
            m.submit_routing(RoutingInput {
                pre_send_switch: false,
                routes_next: false,
            }),
            Ok(DispatchAction::NeedAvailability)
        );
        assert_eq!(
            m.submit_availability(AvailabilityInput {
                agent_disabled: false,
                chat_above_ceiling: false,
            }),
            Ok(DispatchAction::NeedExpiry)
        );
        m
    }

    #[test]
    fn restart_hold_takes_precedence_over_all_other_guards() {
        let mut pre = ready_preflight();
        pre.restart_holds_turns = true;
        pre.stopped = true;
        pre.runs_held = true;
        pre.queue_len = 0;

        let mut chosen_machine = TurnDispatchMachine::new(true);
        assert_eq!(
            chosen_machine.submit_preflight(&pre),
            Ok(DispatchAction::MarkRestartSendNext)
        );
        assert_eq!(chosen_machine.phase(), Phase::Done);

        let mut unchosen_machine = TurnDispatchMachine::new(false);
        assert_eq!(
            unchosen_machine.submit_preflight(&pre),
            Ok(DispatchAction::Stop(StopReason::RestartHoldsTurns))
        );
        assert_eq!(unchosen_machine.phase(), Phase::Done);
    }

    #[test]
    fn preflight_guard_precedence_and_subagent_rules() {
        let cases: Vec<(fn(&mut PreflightInput), StopReason)> = vec![
            (|p| p.stopped = true, StopReason::Stopped),
            (|p| p.runs_held = true, StopReason::RunsHeld),
            (|p| p.live_current = false, StopReason::NotLiveCurrent),
            (
                |p| p.applying_pending_switch = true,
                StopReason::ApplyingPendingSwitch,
            ),
            (
                |p| p.has_active_transition = true,
                StopReason::ActiveTransition,
            ),
            (|p| p.teardown_pending = true, StopReason::TeardownPending),
            (|p| p.has_sending_steer = true, StopReason::SendingSteer),
            (|p| p.is_subagent = true, StopReason::SubagentBlocked),
            (|p| p.agent_registered = false, StopReason::AgentMissing),
            (|p| p.queue_len = 0, StopReason::QueueEmpty),
            (|p| p.queue_paused = true, StopReason::QueuePaused),
            (
                |p| p.status = SessionStatus::Running,
                StopReason::StatusNotEligible,
            ),
            (
                |p| p.status = SessionStatus::Starting,
                StopReason::StatusNotEligible,
            ),
            (
                |p| p.status = SessionStatus::AwaitingPermission,
                StopReason::StatusNotEligible,
            ),
            (
                |p| p.status = SessionStatus::Unknown,
                StopReason::StatusNotEligible,
            ),
            (
                |p| p.waits_for_worktree = true,
                StopReason::WaitsForWorktree,
            ),
            (
                |p| p.plugin_routing_waiting = true,
                StopReason::PluginRoutingWaiting,
            ),
        ];

        for (mutate, expected) in cases {
            let mut pre = ready_preflight();
            mutate(&mut pre);
            let mut m = TurnDispatchMachine::new(false);
            assert_eq!(m.submit_preflight(&pre), Ok(DispatchAction::Stop(expected)));
            assert_eq!(m.phase(), Phase::Done);
        }

        // Direct-promptable swarm worker subagent is allowed.
        let mut swarm_pre = ready_preflight();
        swarm_pre.is_subagent = true;
        swarm_pre.direct_promptable_swarm_worker = true;
        let mut swarm = TurnDispatchMachine::new(false);
        assert_eq!(
            swarm.submit_preflight(&swarm_pre),
            Ok(DispatchAction::NeedRouting)
        );

        // Paused queue is bypassed when chosen == true.
        let mut paused_pre = ready_preflight();
        paused_pre.queue_paused = true;
        let mut paused = TurnDispatchMachine::new(true);
        assert_eq!(
            paused.submit_preflight(&paused_pre),
            Ok(DispatchAction::NeedRouting)
        );
    }

    #[test]
    fn auth_required_and_failed_allow_pre_send_routing_then_stop_if_unrouted() {
        for status in [SessionStatus::AuthRequired, SessionStatus::Failed] {
            let mut pre = ready_preflight();
            pre.status = status;

            // Pre-send switch routes even when session is failed/auth_required.
            let mut routed = TurnDispatchMachine::new(true);
            assert_eq!(
                routed.submit_preflight(&pre),
                Ok(DispatchAction::NeedRouting)
            );
            assert_eq!(
                routed.submit_routing(RoutingInput {
                    pre_send_switch: true,
                    routes_next: false,
                }),
                Ok(DispatchAction::RunPreSendSwitch { chosen: true })
            );
            assert_eq!(routed.phase(), Phase::Done);

            // Plugin route triggers pre-send switch when switch eval was false.
            let mut plugin_routed = TurnDispatchMachine::new(false);
            assert_eq!(
                plugin_routed.submit_preflight(&pre),
                Ok(DispatchAction::NeedRouting)
            );
            assert_eq!(
                plugin_routed.submit_routing(RoutingInput {
                    pre_send_switch: false,
                    routes_next: true,
                }),
                Ok(DispatchAction::RunPreSendSwitch { chosen: false })
            );

            // Without a route, non-sendable status stops before availability/ceiling.
            let mut stopped = TurnDispatchMachine::new(false);
            assert_eq!(
                stopped.submit_preflight(&pre),
                Ok(DispatchAction::NeedRouting)
            );
            assert_eq!(
                stopped.submit_routing(RoutingInput {
                    pre_send_switch: false,
                    routes_next: false,
                }),
                Ok(DispatchAction::Stop(StopReason::StatusNotSendable))
            );
            assert_eq!(stopped.phase(), Phase::Done);
        }
    }

    #[test]
    fn disabled_agent_blocks_before_bot_ceiling_and_ceiling_preserves_chosen() {
        let pre = ready_preflight();

        let mut disabled = TurnDispatchMachine::new(true);
        assert_eq!(
            disabled.submit_preflight(&pre),
            Ok(DispatchAction::NeedRouting)
        );
        assert_eq!(
            disabled.submit_routing(RoutingInput {
                pre_send_switch: false,
                routes_next: false,
            }),
            Ok(DispatchAction::NeedAvailability)
        );
        assert_eq!(
            disabled.submit_availability(AvailabilityInput {
                agent_disabled: true,
                chat_above_ceiling: true,
            }),
            Ok(DispatchAction::Stop(StopReason::AgentDisabled))
        );
        assert_eq!(disabled.phase(), Phase::Done);

        let mut capped = TurnDispatchMachine::new(true);
        assert_eq!(
            capped.submit_preflight(&pre),
            Ok(DispatchAction::NeedRouting)
        );
        assert_eq!(
            capped.submit_routing(RoutingInput {
                pre_send_switch: false,
                routes_next: false,
            }),
            Ok(DispatchAction::NeedAvailability)
        );
        assert_eq!(
            capped.submit_availability(AvailabilityInput {
                agent_disabled: false,
                chat_above_ceiling: true,
            }),
            Ok(DispatchAction::CapBotChat { chosen: true })
        );
        assert_eq!(capped.phase(), Phase::Done);
    }

    #[test]
    fn expiry_drop_all_clears_queue_and_partial_drop_persists_only_when_dropped() {
        let mut pre = ready_preflight();
        pre.queue_len = 3;

        // All items expired.
        let mut all_expired = advance_to_expiry(false, pre);
        assert_eq!(
            all_expired.submit_expiry(ExpiryInput {
                first_due_index: None,
            }),
            Ok(DispatchAction::DropAllAndClear { drop_count: 3 })
        );
        assert_eq!(all_expired.phase(), Phase::Done);

        // Two expired, third waits for helpers -> persist trimmed queue from index 2.
        let mut partial_helpers = advance_to_expiry(false, pre);
        assert_eq!(
            partial_helpers.submit_expiry(ExpiryInput {
                first_due_index: Some(2),
            }),
            Ok(DispatchAction::NeedHelpersAndContext {
                drop_count: 2,
                next_index: 2,
            })
        );
        assert_eq!(
            partial_helpers.submit_helpers_and_context(&HelpersAndContextInput {
                waits_for_helpers: true,
                first_text_prefix: None,
                usage_used: Some(200_000.0),
                usage_size: Some(100_000.0),
                usage_pending: false,
            }),
            Ok(DispatchAction::WaitForHelpers {
                persist_trimmed_queue: true,
                keep_from_index: 2,
            })
        );
        assert_eq!(partial_helpers.phase(), Phase::Done);

        // Zero expired, first waits for helpers -> do not persist trimmed queue.
        let mut no_drop_helpers = advance_to_expiry(false, pre);
        assert_eq!(
            no_drop_helpers.submit_expiry(ExpiryInput {
                first_due_index: Some(0),
            }),
            Ok(DispatchAction::NeedHelpersAndContext {
                drop_count: 0,
                next_index: 0,
            })
        );
        assert_eq!(
            no_drop_helpers.submit_helpers_and_context(&HelpersAndContextInput {
                waits_for_helpers: true,
                first_text_prefix: None,
                usage_used: None,
                usage_size: None,
                usage_pending: false,
            }),
            Ok(DispatchAction::WaitForHelpers {
                persist_trimmed_queue: false,
                keep_from_index: 0,
            })
        );
    }

    #[test]
    fn auto_compact_gates_and_compact_command_bypass() {
        let mut pre = ready_preflight();
        pre.queue_len = 3;

        // Full context + non-compact prompt + canAutoCompact == true -> StartAutoCompact.
        let mut compact = advance_to_expiry(true, pre);
        assert_eq!(
            compact.submit_expiry(ExpiryInput {
                first_due_index: Some(1),
            }),
            Ok(DispatchAction::NeedHelpersAndContext {
                drop_count: 1,
                next_index: 1,
            })
        );
        assert_eq!(
            compact.submit_helpers_and_context(&HelpersAndContextInput {
                waits_for_helpers: false,
                first_text_prefix: Some("continue"),
                usage_used: Some(128_000.0),
                usage_size: Some(128_000.0),
                usage_pending: false,
            }),
            Ok(DispatchAction::NeedAutoCompact)
        );
        assert_eq!(
            compact.submit_auto_compact(true),
            Ok(DispatchAction::StartAutoCompact {
                persist_trimmed_queue: true,
                keep_from_index: 1,
                chosen: true,
            })
        );
        assert_eq!(compact.phase(), Phase::Done);

        // Full context + canAutoCompact == false -> proceeds to PrepareDelivery.
        let mut cannot_compact = advance_to_expiry(false, pre);
        assert_eq!(
            cannot_compact.submit_expiry(ExpiryInput {
                first_due_index: Some(2),
            }),
            Ok(DispatchAction::NeedHelpersAndContext {
                drop_count: 2,
                next_index: 2,
            })
        );
        assert_eq!(
            cannot_compact.submit_helpers_and_context(&HelpersAndContextInput {
                waits_for_helpers: false,
                first_text_prefix: Some("continue"),
                usage_used: Some(150_000.0),
                usage_size: Some(128_000.0),
                usage_pending: false,
            }),
            Ok(DispatchAction::NeedAutoCompact)
        );
        assert_eq!(
            cannot_compact.submit_auto_compact(false),
            Ok(DispatchAction::PrepareDelivery {
                next_index: 2,
                rest_from_index: 3,
                clear_queue_paused: true,
            })
        );
        assert_eq!(
            cannot_compact.submit_delivery_gate(false),
            Ok(DispatchAction::SendQueued)
        );

        // Explicit `/compact` prompt bypasses auto-compact gate even when context is full.
        let mut manual_compact = advance_to_expiry(false, pre);
        assert_eq!(
            manual_compact.submit_expiry(ExpiryInput {
                first_due_index: Some(0),
            }),
            Ok(DispatchAction::NeedHelpersAndContext {
                drop_count: 0,
                next_index: 0,
            })
        );
        assert_eq!(
            manual_compact.submit_helpers_and_context(&HelpersAndContextInput {
                waits_for_helpers: false,
                first_text_prefix: Some("  /COMPACT focus"),
                usage_used: Some(128_000.0),
                usage_size: Some(128_000.0),
                usage_pending: false,
            }),
            Ok(DispatchAction::PrepareDelivery {
                next_index: 0,
                rest_from_index: 1,
                clear_queue_paused: false,
            })
        );
    }

    #[test]
    fn unheld_refusal_redrains_with_chosen_cleared_to_false() {
        let mut pre = ready_preflight();
        pre.queue_paused = true;
        pre.queue_len = 2;

        // First pass: chosen == true bypasses paused queue, pops item 0, rest has 1 item
        // so queuePaused stays true.
        let mut m = advance_to_expiry(true, pre);
        assert_eq!(
            m.submit_expiry(ExpiryInput {
                first_due_index: Some(0),
            }),
            Ok(DispatchAction::NeedHelpersAndContext {
                drop_count: 0,
                next_index: 0,
            })
        );
        assert_eq!(
            m.submit_helpers_and_context(&HelpersAndContextInput {
                waits_for_helpers: false,
                first_text_prefix: Some("webhook"),
                usage_used: Some(10.0),
                usage_size: Some(100.0),
                usage_pending: false,
            }),
            Ok(DispatchAction::PrepareDelivery {
                next_index: 0,
                rest_from_index: 1,
                clear_queue_paused: false,
            })
        );
        assert_eq!(m.submit_delivery_gate(true), Ok(DispatchAction::Redrain));
        assert_eq!(m.phase(), Phase::AwaitingPreflight);
        assert!(!m.chosen());
        assert_eq!(m.redrain_count(), 1);

        // Second pass: queue is still paused with 1 item remaining; since chosen is now false,
        // the re-drain stops on QueuePaused instead of delivering the unchosen second prompt.
        let mut second_pre = pre;
        second_pre.queue_len = 1;
        assert_eq!(
            m.submit_preflight(&second_pre),
            Ok(DispatchAction::Stop(StopReason::QueuePaused))
        );
        assert_eq!(m.phase(), Phase::Done);
    }

    #[test]
    fn closed_status_can_send_and_untrusted_inputs_fail_closed() {
        assert_eq!(SessionStatus::parse("ready"), SessionStatus::Ready);
        assert_eq!(SessionStatus::parse("closed"), SessionStatus::Closed);
        assert_eq!(
            SessionStatus::parse("auth_required"),
            SessionStatus::AuthRequired
        );
        assert_eq!(SessionStatus::parse("failed"), SessionStatus::Failed);
        assert_eq!(SessionStatus::parse("unexpected"), SessionStatus::Unknown);
        assert!(SessionStatus::Closed.can_send());

        let mut pre = ready_preflight();
        pre.status = SessionStatus::Closed;
        pre.queue_len = 1;
        let mut m = advance_to_expiry(false, pre);

        // Out-of-bounds queue index is rejected without advancing phase.
        assert_eq!(
            m.submit_expiry(ExpiryInput {
                first_due_index: Some(1),
            }),
            Err(DispatchError::InvalidQueueIndex)
        );
        assert_eq!(m.phase(), Phase::AwaitingExpiry);

        // Out-of-order phase call is rejected.
        assert_eq!(
            m.submit_delivery_gate(false),
            Err(DispatchError::InvalidPhase)
        );
        assert_eq!(
            m.submit_auto_compact(true),
            Err(DispatchError::InvalidPhase)
        );

        // Valid index 0 delivers and clears queuePaused.
        assert_eq!(
            m.submit_expiry(ExpiryInput {
                first_due_index: Some(0),
            }),
            Ok(DispatchAction::NeedHelpersAndContext {
                drop_count: 0,
                next_index: 0,
            })
        );
        assert_eq!(
            m.submit_helpers_and_context(&HelpersAndContextInput {
                waits_for_helpers: false,
                first_text_prefix: None,
                usage_used: None,
                usage_size: None,
                usage_pending: false,
            }),
            Ok(DispatchAction::PrepareDelivery {
                next_index: 0,
                rest_from_index: 1,
                clear_queue_paused: true,
            })
        );
        assert_eq!(
            m.submit_delivery_gate(false),
            Ok(DispatchAction::SendQueued)
        );
        assert_eq!(m.submit_preflight(&pre), Err(DispatchError::InvalidPhase));
    }

    #[test]
    fn compact_command_and_context_window_predicates_match_js_semantics() {
        assert!(is_compact_command_text(Some("/compact")));
        assert!(is_compact_command_text(Some(" \t\n/CoMpAcT\r\n")));
        assert!(is_compact_command_text(Some("\u{FEFF}/compact\u{3000}now")));
        assert!(!is_compact_command_text(Some("/compaction")));
        assert!(!is_compact_command_text(Some("/compact-now")));
        assert!(!is_compact_command_text(Some("please /compact")));
        assert!(!is_compact_command_text(Some("\u{0085}/compact")));
        assert!(!is_compact_command_text(Some(
            "\u{4F60}\u{597D}\u{4E16}\u{754C}"
        )));
        assert!(!is_compact_command_text(Some("")));
        assert!(!is_compact_command_text(None));

        assert!(is_context_window_full(Some(100.0), Some(100.0), false));
        assert!(is_context_window_full(Some(120.0), Some(100.0), false));
        assert!(!is_context_window_full(Some(99.9), Some(100.0), false));
        assert!(!is_context_window_full(Some(100.0), Some(100.0), true));
        assert!(!is_context_window_full(Some(100.0), Some(0.0), false));
        assert!(!is_context_window_full(Some(100.0), Some(-10.0), false));
        assert!(!is_context_window_full(Some(f64::NAN), Some(100.0), false));
        assert!(!is_context_window_full(
            Some(f64::INFINITY),
            Some(100.0),
            false
        ));
        assert!(!is_context_window_full(
            Some(100.0),
            Some(f64::INFINITY),
            false
        ));
        assert!(!is_context_window_full(None, Some(100.0), false));
        assert!(!is_context_window_full(Some(100.0), None, false));
    }
}
