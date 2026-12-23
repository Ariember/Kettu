// Standalone first-turn create adapter for adopting a prepared session in `live-client.ts`
// without directly editing `live-client.ts` (owned by another parallel stream).
//
// Integration example inside `LiveClient.dispatch` (`case 'create'`):
//   const preparedTarget = {
//     agentId: options.agentId,
//     projectPath: options.projectPath,
//     worktree: req.worktree,
//   }
//   const claimedPreparedId = claimPreparedIdForCreate(sessionsService, preparedTarget)
//   try {
//     const session = await this.port.request(
//       'sessions.create',
//       attachPreparedId({ ...options, prompt, ...(req.worktree ? { worktree: req.worktree } : {}) }, claimedPreparedId),
//     )
//     await settlePreparedAfterCreate(sessionsService, preparedTarget, session.id, claimedPreparedId)
//   } catch (error) {
//     await settlePreparedAfterCreate(sessionsService, preparedTarget, null, claimedPreparedId)
//     throw error
//   }
import type { PreparedCreateMatch } from './live-session-controls-lifecycle'

export type { PreparedCreateMatch }

export interface PreparedCreateSource {
  claimPreparedForCreate(match: PreparedCreateMatch): string | null
  settlePreparedAfterCreate(
    match: Pick<PreparedCreateMatch, 'agentId' | 'projectPath' | 'parentId'>,
    createdSessionId: string | null,
    claimedPreparedId: string | null,
  ): Promise<void>
}

/**
 * Claims the held prepared session id matching `target` right before `sessions.create`,
 * returning `null` when no matching prepared session exists or when worktree/role/provider
 * overrides prevent adoption.
 */
export function claimPreparedIdForCreate(
  source: PreparedCreateSource | null | undefined,
  target: PreparedCreateMatch,
): string | null {
  return source ? source.claimPreparedForCreate(target) : null
}

/** Attaches `preparedId` to `sessions.create` params only when a valid prepared session was claimed. */
export function attachPreparedId<T extends Record<string, unknown>>(
  params: T,
  preparedId: string | null | undefined,
): T & { preparedId?: string } {
  if (!preparedId) return params
  return { ...params, preparedId }
}

/**
 * Reconciles prepared-session state after `sessions.create` resolves or rejects:
 * adopted sessions keep their handle untouched, while un-adopted or failed claims are discarded.
 */
export async function settlePreparedAfterCreate(
  source: PreparedCreateSource | null | undefined,
  target: Pick<PreparedCreateMatch, 'agentId' | 'projectPath' | 'parentId'>,
  createdSessionId: string | null,
  claimedPreparedId: string | null,
): Promise<void> {
  if (!source) return
  await source.settlePreparedAfterCreate(target, createdSessionId, claimedPreparedId)
}
