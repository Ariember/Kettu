// Pure type contract for the native Rust queued turn dispatch state machine.

export type TurnDispatchAction =
  | 'stop'
  | 'mark_restart_send_next'
  | 'need_routing'
  | 'run_pre_send_switch'
  | 'need_availability'
  | 'cap_bot_chat'
  | 'need_expiry'
  | 'drop_all_and_clear'
  | 'need_helpers_and_context'
  | 'wait_for_helpers'
  | 'need_auto_compact'
  | 'start_auto_compact'
  | 'prepare_delivery'
  | 'redrain'
  | 'send_queued'

export type TurnDispatchStopReason =
  | 'restart_holds_turns'
  | 'stopped'
  | 'runs_held'
  | 'not_live_current'
  | 'applying_pending_switch'
  | 'active_transition'
  | 'teardown_pending'
  | 'sending_steer'
  | 'subagent_blocked'
  | 'agent_missing'
  | 'queue_empty'
  | 'queue_paused'
  | 'status_not_eligible'
  | 'waits_for_worktree'
  | 'plugin_routing_waiting'
  | 'status_not_sendable'
  | 'agent_disabled'

export interface TurnDispatchPreflight {
  restartHoldsTurns: boolean
  stopped: boolean
  runsHeld: boolean
  liveCurrent: boolean
  applyingPendingSwitch: boolean
  hasActiveTransition: boolean
  teardownPending: boolean
  hasSendingSteer: boolean
  isSubagent: boolean
  directPromptableSwarmWorker: boolean
  agentRegistered: boolean
  status: string
  queueLen: number
  queuePaused: boolean
  waitsForWorktree: boolean
  pluginRoutingWaiting: boolean
}

export interface TurnDispatchHelpersContext {
  waitsForHelpers: boolean
  firstTextPrefix?: string | null
  usageUsed?: number | null
  usageSize?: number | null
  usagePending: boolean
}

export interface TurnDispatchStep {
  action: TurnDispatchAction
  stopReason: TurnDispatchStopReason | null
  chosen: boolean
  dropCount: number
  nextIndex: number
  restFromIndex: number
  keepFromIndex: number
  persistTrimmedQueue: boolean
  clearQueuePaused: boolean
}

export interface NativeTurnDispatchHandle {
  submitPreflight(input: TurnDispatchPreflight): TurnDispatchStep
  submitRouting(preSendSwitch: boolean, routesNext: boolean): TurnDispatchStep
  submitAvailability(agentDisabled: boolean, chatAboveCeiling: boolean): TurnDispatchStep
  submitExpiry(firstDueIndex?: number | null): TurnDispatchStep
  submitHelpersAndContext(input: TurnDispatchHelpersContext): TurnDispatchStep
  submitAutoCompact(canAutoCompact: boolean): TurnDispatchStep
  submitDeliveryGate(refusedUnheld: boolean): TurnDispatchStep
}

export interface TurnDispatchKernel {
  NativeTurnDispatch: new (chosen: boolean) => NativeTurnDispatchHandle
}
