import type { StopReason } from '@shared/thread'
import { hostKernel } from './native-kernel'
import type { Turn } from './sessions/live'

type Event = 'prepare' | 'dispatch' | 'cancel' | 'cancelFailed' | 'cancelTimeout' | 'finish'
type Effect =
  | 'ignore'
  | 'prepare'
  | 'send'
  | 'settle'
  | 'interrupt'
  | 'pending'
  | 'resume'
  | 'expire'
  | 'finish'

export interface TurnLifecycleKernel {
  advanceTurn(
    event: Event,
    dispatched: boolean,
    cancelling: boolean,
    ended: boolean,
    connected: boolean,
  ): { effect: Effect; dispatched: boolean; cancelling: boolean; ended: boolean }
  turnHandoff(
    reason: StopReason,
    suppressReport: boolean,
    endedFromWait: boolean,
    sendNext: boolean,
    sendNextInterSession: boolean,
  ): { reason: StopReason; chosen: boolean; chosenInterSession: boolean }
}

export function advanceTurn(turn: Turn, event: Event, connected = false): Effect {
  const next = hostKernel().advanceTurn(
    event,
    turn.promptDispatched !== false,
    turn.cancelRequested,
    turn.ended,
    connected,
  )
  turn.promptDispatched = next.dispatched
  turn.cancelRequested = next.cancelling
  turn.ended = next.ended
  return next.effect
}

export function turnHandoff(
  turn: Turn,
  reason: StopReason,
  sendNext: boolean,
  sendNextInterSession: boolean,
) {
  return hostKernel().turnHandoff(
    reason,
    turn.suppressReport === true,
    turn.endedFromWait === true,
    sendNext,
    sendNextInterSession,
  )
}
