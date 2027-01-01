/**
 * Translates `(originHostId, targetHostId)` from the calling desktop's perspective into the
 * `targetHostId` expected by `originHostId`'s `sessions.dispatchRemote`:
 * - When `originHostId === null`, keeps `targetHostId` unchanged (`null` = local, id = remote).
 * - When `targetHostId === originHostId`, returns `null` (origin host itself).
 * - When `originHostId !== null` and `targetHostId === null` (targeting this computer from a
 *   remote origin session), returns `selfHostId` so the origin host routes back to this computer;
 *   returns `undefined` if `selfHostId` is unavailable (never falls back to `null`, which would
 *   execute on the remote origin host itself).
 */
export function resolveRemoteDispatchTargetHostId(input: {
  originHostId: string | null
  targetHostId: string | null
  selfHostId?: string | null
}): string | null | undefined {
  if (input.originHostId === null) return input.targetHostId
  if (input.targetHostId === input.originHostId) return null
  if (input.targetHostId === null) {
    const cleanSelf = input.selfHostId?.trim() || ''
    if (!cleanSelf || cleanSelf === input.originHostId) return undefined
    return cleanSelf
  }
  return input.targetHostId
}

/**
 * Translates a `RemoteDelegationEntry.targetHostId` recorded on `originHostId` back into the
 * calling desktop's perspective (`null` for this computer, or a paired remote host id):
 * - A `null` recorded target means the origin host itself (`originHostId`).
 * - A recorded target matching this computer's `selfHostId` resolves to `null` (this computer).
 */
export function resolveDelegatedTargetHostId(input: {
  originHostId: string | null
  recordedTargetHostId: string | null
  selfHostId?: string | null
}): string | null {
  if (input.recordedTargetHostId === null) return input.originHostId
  const cleanSelf = input.selfHostId?.trim() || ''
  if (input.originHostId !== null && cleanSelf && input.recordedTargetHostId === cleanSelf) {
    return null
  }
  return input.recordedTargetHostId
}
