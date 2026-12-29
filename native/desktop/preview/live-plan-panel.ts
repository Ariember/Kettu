import type { SessionSummary } from '@shared/agent-host'
import { resolvePlanStepSessions, type PlanStepTiming } from '@shared/plan-subagents'
import type { PlanEntry, PlanItem, ThreadState } from '@shared/thread'

export interface PlanSessions {
  planChildren(parentId: string): Record<string, SessionSummary>
  rawSummary(id: string): SessionSummary | undefined
}

interface SeenStep extends PlanStepTiming {
  content: string
  status: PlanItem['status']
}

export interface PlanPanelData {
  steps?: Array<PlanStepTiming & { children?: string[] }>
  stoppedAt?: number
}

// Keep observations with the open replica. A running step from the initial snapshot
// may have started hours ago and cannot be timed from when this window opened.
export class LivePlanPanel {
  private seen: SeenStep[] | undefined

  constructor(private readonly sessions: PlanSessions) {}

  project(state: ThreadState, plan: PlanEntry, now = Date.now()): PlanPanelData {
    const previous = this.seen
    this.seen = plan.items.map(({ status, content }, i) => {
      const old = previous?.[i]
      if (old?.content === content && old.status === status) return old
      if (status === 'in_progress' && previous) return { content, status, startedAt: now }
      if (status === 'completed' && old?.content === content && old.startedAt !== undefined) {
        return {
          content,
          status,
          startedAt: old.startedAt,
          durationMs: Math.max(0, now - old.startedAt),
        }
      }
      return { content, status }
    })
    const parentSessionId = state.session.id
    const sessionsById = this.sessions.planChildren(parentSessionId)
    const linked = Object.keys(sessionsById).length
      ? resolvePlanStepSessions({
          plan,
          threadState: state,
          sessionsById,
          parentSessionId,
          stepTimes: this.seen,
        })
      : []
    const steps = this.seen.map(({ startedAt, durationMs }, i) => {
      const children = linked[i]?.map(({ id }) => id)
      return {
        ...(startedAt !== undefined ? { startedAt } : {}),
        ...(durationMs !== undefined ? { durationMs } : {}),
        ...(children?.length ? { children } : {}),
      }
    })
    return steps.some((step) => step.startedAt !== undefined || step.children) ? { steps } : {}
  }

  stoppedAt(state: ThreadState, updatedAt?: number): number | undefined {
    if (state.session.waitingBackground || state.session.status === 'starting') return
    const at = this.sessions.rawSummary(state.session.id)?.lastTurn?.endedAt
    if (typeof at === 'number' && Number.isSafeInteger(at) && at > 0 && at >= (updatedAt ?? 0)) {
      return at
    }
  }
}
