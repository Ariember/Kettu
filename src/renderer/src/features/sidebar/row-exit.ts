import type { TargetAndTransition, Variants } from 'motion/react'
import { prefersReducedMotion } from '@renderer/stores/settings'
import { useSessionsStore } from '@renderer/stores/sessions'

/** --ease-out-quint and --ease-standard. */
const EASE_OUT = [0.22, 1, 0.36, 1] as const
const EASE_STANDARD = [0.2, 0.8, 0.2, 1] as const

/** How long an action's mark waits for its row to leave or come back. */
const MARK_MS = 3_000

/** Sessions that Undo brings back, by when. */
const returning = new Map<string, number>()

const fresh = (at: number | undefined): boolean =>
  at !== undefined && performance.now() - at < MARK_MS

/** Undo brings these sessions back, so their rows come back with a fade. */
export function markReturning(ids: readonly string[]): void {
  const at = performance.now()
  for (const id of ids) returning.set(id, at)
  setTimeout(() => {
    for (const id of ids) if (returning.get(id) === at) returning.delete(id)
  }, MARK_MS)
}

// --duration-fast to fade and slide out, then --duration-base to close the space.
const QUIET: TargetAndTransition = {
  opacity: 0,
  x: -12,
  height: 0,
  overflow: 'hidden',
  pointerEvents: 'none',
  transition: {
    opacity: { duration: 0.15, ease: EASE_OUT },
    x: { duration: 0.15, ease: EASE_OUT },
    height: { duration: 0.18, delay: 0.15, ease: EASE_STANDARD },
  },
}

const FADE: TargetAndTransition = {
  opacity: 0,
  height: 0,
  overflow: 'hidden',
  pointerEvents: 'none',
  transition: { opacity: { duration: 0.15 }, height: { duration: 0, delay: 0.15 } },
}

const AT_ONCE: TargetAndTransition = { transition: { duration: 0 } }

/** Only animate removal on archive or deletion, never on a move or filter change. */
function exitOf(sessionId: string): TargetAndTransition {
  const summary = useSessionsStore.getState().byId[sessionId]
  if (summary && !summary.archivedAt) return AT_ONCE
  return prefersReducedMotion() ? FADE : QUIET
}

/** A session row's variants: `exit` as above, and `hidden` for a row Undo brings back. */
export function rowVariants(sessionId: string): Variants {
  return {
    hidden: { opacity: 0, y: 4 },
    shown: {
      opacity: 1,
      x: 0,
      y: 0,
      height: 'auto',
      overflow: 'visible',
      pointerEvents: 'auto',
      transition: { duration: 0.18, ease: EASE_OUT },
    },
    exit: () => exitOf(sessionId),
  }
}

export function isReturning(sessionId: string): boolean {
  return fresh(returning.get(sessionId))
}
