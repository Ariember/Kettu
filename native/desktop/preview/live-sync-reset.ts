// A normal manager can never clear the vault. A host-only capability is
// registered on each eligible backend instance, separate from backend.reset().
import type { SyncRemoteStatus, SyncStorageBackend } from '@shared/config-sync'
import { PreviewError } from './protocol'

const resetters = new WeakMap<SyncStorageBackend, SyncStorageBackend['reset']>()
const REVIEW_MS = 60_000

export function registerReset(backend: SyncStorageBackend, run: SyncStorageBackend['reset']): void {
  if (resetters.has(backend)) throw new PreviewError('operation_restricted')
  resetters.set(backend, run)
}

export interface ResetScope {
  accountId: string
  deviceId: string
  backendId: string
  localKey: string
  generation: number
}

interface Pending {
  scope: ResetScope
  status: SyncRemoteStatus
  opened: number
  revision: number
}

function validStatus(status: SyncRemoteStatus): void {
  if (status.enabled !== true || status.proRequired) throw new PreviewError('operation_restricted')
  const values = [status.vaultGeneration, status.cursor, status.usedBytes]
  if (status.itemCount !== undefined) values.push(status.itemCount)
  if (status.vaultGeneration < 1 || values.some((n) => !Number.isSafeInteger(n) || n < 0))
    throw new PreviewError('request_failed')
}

/** No ticket, key, account or backend identifier is sent to the renderer. */
export class VaultReset {
  private pending?: Pending
  private issued?: Pending

  clear(): void {
    this.pending = undefined
    this.issued = undefined
  }

  review(
    backend: SyncStorageBackend,
    scope: ResetScope,
    status: SyncRemoteStatus,
    revision: number,
    now: number,
  ): void {
    this.clear()
    if (!resetters.has(backend) || !scope.backendId || scope.backendId !== backend.id)
      throw new PreviewError('operation_restricted')
    validStatus(status)
    this.pending = { scope: { ...scope }, status: { ...status }, revision, opened: now }
  }

  take(revision: number): Pending {
    const pending = this.pending
    this.clear()
    if (!pending || pending.revision !== revision) throw new PreviewError('conflict')
    this.issued = pending
    return pending
  }

  check(pending: Pending, scope: ResetScope, status: SyncRemoteStatus, now: number): void {
    const prev = pending.scope
    const remote = pending.status
    validStatus(status)
    if (
      this.issued !== pending ||
      !Number.isSafeInteger(now) ||
      !Number.isSafeInteger(pending.opened) ||
      now < pending.opened ||
      now - pending.opened >= REVIEW_MS ||
      scope.accountId !== prev.accountId ||
      scope.backendId !== prev.backendId ||
      scope.deviceId !== prev.deviceId ||
      scope.localKey !== prev.localKey ||
      scope.generation !== prev.generation ||
      remote.vaultGeneration !== status.vaultGeneration ||
      remote.cursor !== status.cursor ||
      remote.usedBytes !== status.usedBytes ||
      remote.itemCount !== status.itemCount
    )
      throw new PreviewError('conflict')
  }

  // The operation checks the remote generation/cursor again after all local
  // work, immediately before sending the single destructive request.
  submit(
    pending: Pending,
    backend: SyncStorageBackend,
    scope: ResetScope,
    status: SyncRemoteStatus,
    now: number,
    markSent: () => void,
  ): ReturnType<SyncStorageBackend['reset']> {
    this.check(pending, scope, status, now)
    this.clear()
    const run = resetters.get(backend)
    if (!run || backend.id !== scope.backendId) throw new PreviewError('operation_restricted')
    resetters.delete(backend)
    markSent()
    return run()
  }
}
