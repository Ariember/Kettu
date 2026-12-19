// A paired device can signal a changed preference group. It cannot submit a
// patch: selected values still come from the authenticated encrypted vault.
import {
  encodeSyncItemId,
  type SyncPeerChangeNotification,
  type SyncPeerNotifier,
} from '@shared/config-sync'
import { DataLaneRouter } from '../../../src/remote-host/data-lane'
import { DataLaneSyncPeerNotifier, SyncRelayService } from '../../../src/remote-host/sync-relay'
import { CLIENT_PREFS_WIRE_ID } from './live-client-prefs'
import { collectionOf, type CollectionChoices } from './live-sync-domains'
import type { RemoteHub } from './live-remote-hub'
import { PairedKeyHandoff } from './live-sync-handoff'
import { PreviewError } from './protocol'

export interface RelayIdentity {
  accountId: string
  deviceId: string
  groups: ReadonlySet<string>
  client: boolean
  collections?: CollectionChoices
  active(): boolean
}

const known = new Set(
  ['general', 'appearance', 'thread', 'notifications', 'terminal', 'usage'].map(encodeSyncItemId),
)

export function preferenceNotice(
  owner: RelayIdentity,
  notification: SyncPeerChangeNotification,
): SyncPeerChangeNotification | undefined {
  if (
    !owner.active() ||
    owner.accountId !== notification.accountId ||
    !Number.isSafeInteger(notification.vaultGeneration) ||
    !Number.isFinite(notification.sentAt)
  )
    return
  const allowed = new Set(Array.from(owner.groups, (section) => encodeSyncItemId(section)))
  const changes: SyncPeerChangeNotification['changes'] = []
  const signalled = new Set<string>()
  for (const { domain, itemId, revision, deleted, updatedAt } of notification.changes) {
    if (
      !Number.isSafeInteger(revision) ||
      typeof deleted !== 'boolean' ||
      !Number.isFinite(updatedAt) ||
      domain === 'secrets'
    )
      continue
    let safeId = itemId
    if (domain === 'settings') {
      if (!known.has(itemId) || !allowed.has(itemId)) continue
    } else if (domain === 'client-prefs') {
      if (!owner.client || itemId !== CLIENT_PREFS_WIRE_ID) continue
    } else {
      const selected = collectionOf(domain, itemId)
      if (!selected || !owner.collections?.[selected] || signalled.has(selected)) continue
      signalled.add(selected)
      // The receiving service only needs a wake-up signal. Never disclose
      // document names, arbitrary IDs or secret metadata to a paired host.
      const keys: Partial<Record<typeof selected, string>> = {
        botPersonas: 'bot-persona',
        routines: 'routine',
        sshBookmarks: 'ssh-bookmark',
        modelProviders: 'model-provider',
      }
      safeId = encodeSyncItemId((keys[selected] ?? 'collection') + ':changed')
    }
    changes.push({ domain, itemId: safeId, revision, deleted, updatedAt })
  }
  if (!changes.length) return
  return {
    accountId: owner.accountId,
    sourceDeviceId: notification.sourceDeviceId,
    vaultGeneration: notification.vaultGeneration,
    changes,
    sentAt: notification.sentAt,
  }
}

interface Receiver {
  owner: RelayIdentity
  changed(): void
}

export class LiveSyncRelay {
  private receiver?: Receiver

  readonly handoff: PairedKeyHandoff
  constructor(private readonly hub: RemoteHub) {
    this.handoff = new PairedKeyHandoff(hub)
  }

  listen(owner: RelayIdentity, changed: () => void): () => void {
    const receiver = { owner, changed }
    this.receiver = receiver
    return () => {
      if (this.receiver === receiver) this.receiver = undefined
    }
  }

  attach(router: DataLaneRouter, active: (pairedDeviceId: string) => boolean): () => void {
    if (router.hasCore('sync')) throw new PreviewError('operation_restricted')
    let attached = true
    const detach = router.registerCore('sync', async (request) => {
      if (request.meta?.action === 'key-handoff-request') {
        return this.handoff.receive(request, () => attached && active(request.device.id))
      }
      const receiver = this.receiver
      const current = () =>
        attached &&
        active(request.device.id) &&
        this.receiver === receiver &&
        !!receiver?.owner.active()
      if (!receiver || !current() || request.meta?.action !== 'notify') {
        request.reject({ code: 'forbidden', message: 'Sync notification unavailable' })
        return
      }
      // Bind the receiver before waiting for data. Sign-out, stopping hosting
      // or changing accounts retires even a stream still in the read loop.
      const { owner } = receiver
      const service = new SyncRelayService({
        getAccountId: () => (current() ? owner.accountId : ''),
      })
      const unlisten = service.peerNotifier.subscribe((notification) => {
        if (!current() || notification.sourceDeviceId === owner.deviceId) return
        if (preferenceNotice(owner, notification)) receiver.changed()
      })
      const local = new DataLaneRouter()
      const release = service.register(local)
      try {
        await local.dispatch(request)
      } finally {
        release()
        unlisten()
      }
    })
    return () => {
      attached = false
      detach()
    }
  }

  sender(owner: RelayIdentity, failed: () => void): SyncPeerNotifier {
    const generations = new Map<string, number>()
    if (owner.active()) {
      for (const row of this.hub.list()) {
        const generation = this.hub.settingsGeneration(row.id)
        if (
          row.online &&
          generation !== null &&
          this.hub.client().hostRouteInfo(row.id).supportsDataLane
        ) {
          generations.set(row.id, generation)
        }
      }
    }
    const current = (id: string) =>
      owner.active() &&
      generations.has(id) &&
      this.hub.settingsGeneration(id) === generations.get(id)
    const notifier = new DataLaneSyncPeerNotifier({
      listPeerHostIds: () => [...generations.keys()].filter(current),
      openDataStream: async (id, target, meta, options) => {
        if (
          !current(id) ||
          target.kind !== 'core' ||
          target.service !== 'sync' ||
          meta?.action !== 'notify'
        ) {
          throw new PreviewError('operation_restricted')
        }
        const stream = await this.hub.client().openDataStream(id, target, meta, options)
        if (!current(id)) {
          await stream.cancel({ code: 'unavailable', message: 'Sync notification expired' })
          throw new PreviewError('session_closed')
        }
        return new Proxy(stream, {
          get(target, key) {
            if (key === 'write')
              return async (bytes: Uint8Array) => {
                if (!current(id)) throw new PreviewError('session_closed')
                await target.write(bytes)
              }
            const value: unknown = Reflect.get(target, key, target)
            return typeof value === 'function' ? value.bind(target) : value
          },
        })
      },
      onDeliveryError: () => {
        if (owner.active()) failed()
      },
    })
    return {
      notify: async (notification) => {
        if (notification.sourceDeviceId !== owner.deviceId) return
        const safe = preferenceNotice(owner, notification)
        if (safe) await notifier.notify(safe)
      },
      subscribe: (listener) => notifier.subscribe(listener),
    }
  }
}
