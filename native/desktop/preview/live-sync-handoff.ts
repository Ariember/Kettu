// Only the local, paired data lane carries the existing key-handoff protocol.
// UI requests refer to a reviewed list index and snapshot revision, never to a
// supplied host identifier, account, envelope, nonce or key.
import { randomBytes } from 'node:crypto'
import { DataLaneRouter, type IncomingLaneRequest } from '../../../src/remote-host/data-lane'
import {
  computeHandoffSasCode,
  SyncRelayService,
  type SyncKeyHandoffConfirmRequest,
} from '../../../src/remote-host/sync-relay'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError } from './protocol'

export type HandoffChoice = 'request' | 'approve' | 'reject'
export interface HandoffPeer {
  id: string
  name: string
  generation: number
}
export type WireHandoff = {
  direction: 'incoming' | 'outgoing'
  name: string
  code: string
  via: 'direct' | 'relay' | 'noise'
  status: 'pending' | 'approved' | 'rejected' | 'expired' | 'completed' | 'failed'
}
export interface HandoffSource {
  accountId: string
  active(): boolean
  autoTrust: boolean
  readKey(): Promise<{ deviceId: string; masterKey: Uint8Array } | null>
  publish(): void
}

function nameOf(value: unknown): string {
  if (typeof value !== 'string') return ''
  return value
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, '')
    .trim()
    .slice(0, 96)
}
export function parseHandoff(value: unknown): WireHandoff {
  const raw = value as WireHandoff
  if (
    !raw ||
    !['incoming', 'outgoing'].includes(raw.direction) ||
    !['direct', 'relay', 'noise'].includes(raw.via) ||
    !['pending', 'approved', 'rejected', 'expired', 'completed', 'failed'].includes(raw.status) ||
    !raw.name ||
    nameOf(raw.name) !== raw.name ||
    typeof raw.code !== 'string' ||
    !/^\d{3} \d{3}$/.test(raw.code)
  )
    throw new PreviewError('request_failed')
  const { direction, name, code, via, status } = raw
  return { direction, name, code, via, status }
}
export function projectPeers(raw: unknown): string[] {
  if (!Array.isArray(raw) || raw.length > 128 || raw.some((x) => !x || nameOf(x) !== x))
    throw new PreviewError('request_failed')
  return [...raw] as string[]
}
export function parseHandoffChoice(data: Record<string, unknown>): {
  choice: HandoffChoice
  index: number
} {
  const { choice, index } = data
  if (
    (choice !== 'request' && choice !== 'approve' && choice !== 'reject') ||
    typeof index !== 'number' ||
    !Number.isSafeInteger(index) ||
    index < 0 ||
    index >= 128 ||
    (choice !== 'request' && index !== 0)
  )
    throw new PreviewError('invalid_request')
  return { choice, index }
}

export class PairedKeyHandoff {
  private source?: HandoffSource
  private pending?: { finish: (status: 'approved' | 'rejected' | 'expired') => void }
  private issuing = false
  private incoming?: WireHandoff

  constructor(private readonly hub: RemoteHub) {}

  offer(source: HandoffSource): () => void {
    this.stop()
    this.source = source
    return () => {
      if (this.source === source) this.stop()
    }
  }

  private stop() {
    this.source = undefined
    this.pending?.finish('rejected')
    this.incoming = undefined
  }
  incomingFor(accountId: string): WireHandoff | undefined {
    if (this.source?.active() && this.source.accountId === accountId && this.incoming)
      return { ...this.incoming }
    return undefined
  }
  answer(accountId: string, approve: boolean) {
    if (!this.pending || this.source?.accountId !== accountId || !this.source.active())
      throw new PreviewError('conflict')
    this.pending.finish(approve ? 'approved' : 'rejected')
  }

  private async confirm(
    source: HandoffSource,
    request: SyncKeyHandoffConfirmRequest,
    current: () => boolean,
  ) {
    const { requestingDevice: device, sasCode: code } = request
    if (!current() || !device || device.kind !== 'desktop' || !code || !/^\d{3} \d{3}$/.test(code))
      return false
    if (device.account && device.account !== source.accountId) return false
    const name = nameOf(device.name) || 'Kettu'
    const details: WireHandoff = {
      direction: 'incoming',
      code,
      via: request.via ?? 'noise',
      name,
      status: 'pending',
    }
    const auto = source.autoTrust && device.account === source.accountId
    if (auto) {
      this.incoming = { ...details, status: 'approved' }
      source.publish()
      return current()
    }
    return new Promise<boolean>((resolve) => {
      const finish = (status: 'approved' | 'rejected' | 'expired') => {
        if (this.pending?.finish !== finish) return
        clearTimeout(timer)
        this.pending = undefined
        this.incoming = { ...details, status }
        resolve(status === 'approved' && current())
        if (status === 'expired' && source.active()) source.publish()
      }
      const timer = setTimeout(() => finish('expired'), 60_000)
      timer.unref()
      this.pending = { finish }
      this.incoming = details
      source.publish()
    })
  }

  async receive(request: IncomingLaneRequest, active: () => boolean) {
    const source = this.source
    const current = () => this.source === source && !!source?.active() && active()
    if (!source || !current() || this.issuing || request.device.kind !== 'desktop') {
      request.reject({ code: 'forbidden', message: 'Key handoff unavailable' })
      return
    }
    this.issuing = true
    let issued: Uint8Array | undefined
    let id: string | null = null
    const service = new SyncRelayService({
      getAccountId: () => (current() ? source.accountId : null),
      getLocalDeviceId: () => id,
      confirmKeyHandoff: (input) => this.confirm(source, input, current),
      getMasterKey: async (accountId) => {
        if (accountId !== source.accountId || !current()) return null
        const loaded = await source.readKey()
        if (!loaded) return null
        issued = loaded.masterKey
        id = loaded.deviceId
        return current() ? issued : null
      },
    })
    const local = new DataLaneRouter()
    const release = service.register(local)
    try {
      await local.dispatch(request)
    } finally {
      issued?.fill(0)
      release()
      this.issuing = false
    }
  }

  peers(): HandoffPeer[] {
    const peers: HandoffPeer[] = []
    for (const { id, name, online } of this.hub.list()) {
      if (!online) continue
      const generation = this.hub.settingsGeneration(id)
      if (generation !== null && this.hub.client().hostRouteInfo(id).supportsDataLane)
        peers.push({ id, name: nameOf(name) || 'Kettu', generation })
      if (peers.length === 128) break
    }
    return peers
  }

  async request(
    peer: HandoffPeer,
    accountId: string,
    targetDeviceId: string,
    signal: AbortSignal,
    active: () => boolean,
    pending: (details: WireHandoff) => void,
  ) {
    const current = () =>
      !signal.aborted && active() && this.hub.settingsGeneration(peer.id) === peer.generation
    if (!current()) throw new PreviewError('conflict')
    const nonce = randomBytes(16).toString('base64url')
    const code = computeHandoffSasCode({ accountId, targetDeviceId, nonce })
    const remote = new SyncRelayService({
      openDataStream: async (id, target, meta, options) => {
        if (
          id !== peer.id ||
          target.kind !== 'core' ||
          target.service !== 'sync' ||
          meta?.action !== 'key-handoff-request' ||
          !current()
        )
          throw new PreviewError('operation_restricted')
        const stream = await this.hub.client().openDataStream(id, target, meta, options)
        if (!current()) {
          await stream.cancel({ code: 'unavailable', message: 'Key transfer expired' })
          throw new PreviewError('session_closed')
        }
        return stream
      },
    })
    pending({ direction: 'outgoing', code, name: peer.name, status: 'pending', via: 'noise' })
    const { masterKey } = await remote.requestKeyHandoff(peer.id, {
      accountId,
      targetDeviceId,
      nonce,
      signal,
    })
    if (!current()) {
      masterKey.fill(0)
      throw new PreviewError('conflict')
    }
    return masterKey
  }
}
