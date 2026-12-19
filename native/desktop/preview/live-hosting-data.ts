// The paired-device data services use the same lifetime as the explicitly
// started hosting server. No router, pending offer or open tunnel is reused
// after a port change, revocation or stop.
import { statfs } from 'node:fs/promises'
import type { SettingsFile } from '@shared/settings'
import type { InboxOffer } from '@shared/remote/inbox'
import type { DataLaneRouter } from '../../../src/remote-host/data-lane'
import { HostInboxService } from '../../../src/remote-host/inbox'
import {
  UserForwardsService,
  type ProbeListeningPortsFn,
} from '../../../src/remote-host/user-forwards'
import { PreviewError } from './protocol'

interface Offer {
  id: number
  name: string
  filename: string
  size: number
}

type Pending = {
  offer: Offer
  deviceId: string
  directory: string
  settle: (accept: boolean) => void
}

type Options = {
  probeListeningPorts?: ProbeListeningPortsFn | undefined
  settings: () => SettingsFile['remote']
  active: () => boolean
  known: (id: string) => boolean
  blocked: (port: number) => boolean
  nextId: () => number
  changed: () => void
  label: (input: unknown, limit: number) => string | null
}

export interface WireHostingData {
  ports?: Array<{ port: number; process?: string }>
  directory: string
  free?: number
  recent?: { filename: string; size: number; device: string; time: number; verified: boolean }
  pending?: Offer
  active: Array<{ device: string; port: number; via: 'direct' | 'relay' }>
}

const CONFIRM_MS = 60_000
export class HostingData {
  private readonly forwards: UserForwardsService
  private readonly inbox: HostInboxService
  private readonly waiting: Pending[] = []
  private readonly detach: Array<() => void> = []
  private closed = false
  private free?: { dir: string; bytes: number }
  private freeEpoch = 0
  private ports: WireHostingData['ports']

  constructor(private readonly options: Options) {
    const enabled = () => !this.closed && options.active()
    this.forwards = new UserForwardsService({
      allowUserForwards: () => enabled() && options.settings().allowUserForwards,
      allowLanForwards: () => enabled() && options.settings().allowLanForwards,
      isBlockedPort: options.blocked,
      ...(options.probeListeningPorts ? { probeListeningPorts: options.probeListeningPorts } : {}),
      onChanged: () => {
        if (enabled()) options.changed()
      },
    })
    this.inbox = new HostInboxService({
      getConfig: () => options.settings().inbox,
      requestConfirmation: (offer, device) => this.confirm(offer, device.id, device.name),
      confirmTimeoutMs: CONFIRM_MS,
      onReceived: () => {
        if (!enabled()) return
        options.changed()
        void this.refreshSpace()
      },
    })
  }

  bind(router: DataLaneRouter) {
    if (this.closed || this.detach.length) throw new PreviewError('operation_restricted')
    this.detach.push(this.forwards.register(router))
    this.detach.push(this.inbox.register(router))
    void this.refreshSpace()
  }

  private async refreshSpace() {
    const epoch = ++this.freeEpoch
    const dir = this.inbox.getResolvedDir()
    // A missing default Downloads folder is created by the first transfer.
    // Until then no free-space claim is shown. The inbox checks again on write.
    const fs = await statfs(dir).catch(() => null)
    if (this.closed || epoch !== this.freeEpoch || !this.options.active()) return
    const bytes = fs ? fs.bavail * fs.bsize : NaN
    this.free = Number.isSafeInteger(bytes) && bytes >= 0 ? { dir, bytes } : undefined
    this.options.changed()
  }

  private confirm(incoming: InboxOffer, deviceId: string, deviceName: string): Promise<boolean> {
    if (
      this.closed ||
      !this.options.active() ||
      !this.options.known(deviceId) ||
      this.waiting.length >= 8
    )
      return Promise.resolve(false)
    const name = this.options.label(deviceName, 96)
    const filename = this.options.label(incoming.filename, 255)
    if (!name || !filename) return Promise.resolve(false)
    const offer = { id: this.options.nextId(), name, filename, size: incoming.sizeBytes }
    return new Promise((resolve) => {
      const pending: Pending = {
        offer,
        deviceId,
        directory: this.inbox.getResolvedDir(),
        settle: (accept) => {
          const at = this.waiting.indexOf(pending)
          if (at < 0) return
          this.waiting.splice(at, 1)
          clearTimeout(timer)
          resolve(
            accept &&
              !this.closed &&
              this.options.active() &&
              this.options.known(deviceId) &&
              pending.directory === this.inbox.getResolvedDir(),
          )
          if (!this.closed) this.options.changed()
        },
      }
      const timer = setTimeout(() => pending.settle(false), CONFIRM_MS - 100)
      timer.unref()
      this.waiting.push(pending)
      this.options.changed()
    })
  }

  snapshot(): WireHostingData {
    const directory = this.inbox.getResolvedDir()
    const latest = this.inbox.listRecent()[0]
    const filename = latest && this.options.label(latest.filename, 255)
    const device = latest && this.options.label(latest.deviceName, 96)
    return {
      directory,
      ...(this.ports ? { ports: this.ports } : {}),
      ...(this.free?.dir === directory ? { free: this.free.bytes } : {}),
      ...(latest && filename && device
        ? {
            recent: {
              filename,
              device,
              size: latest.sizeBytes,
              time: latest.receivedAt,
              verified: latest.sha256Verified,
            },
          }
        : {}),
      ...(this.waiting[0] ? { pending: this.waiting[0].offer } : {}),
      active: this.forwards.listActive().map((entry) => ({
        device: this.options.label(entry.deviceName, 96) ?? '—',
        via: entry.via,
        port: entry.port,
      })),
    }
  }

  async refreshPorts() {
    if (this.closed || !this.options.active() || !this.options.settings().allowUserForwards)
      throw new PreviewError('operation_restricted')
    const entries = await this.forwards.listListeningPorts()
    if (this.closed || !this.options.active() || !this.options.settings().allowUserForwards)
      throw new PreviewError('session_closed')
    this.ports = entries.map((entry) => {
      const name = this.options.label(entry.process, 80)
      return { port: entry.port, ...(name ? { process: name } : {}) }
    })
  }

  answer(id: number, accept: boolean) {
    const current = this.waiting[0]
    if (this.closed || !this.options.active() || !current || current.offer.id !== id)
      throw new PreviewError('conflict')
    current.settle(accept)
  }

  changed(field: string) {
    const settings = this.options.settings()
    if (!settings.allowUserForwards) {
      this.ports = undefined
      this.disconnectAll()
    } else if (!settings.allowLanForwards) this.forwards.dropNonLoopback()
    if (field === 'inboxDir' || field === 'inboxConfirm') {
      for (const item of this.waiting.slice()) item.settle(false)
      if (field === 'inboxDir') void this.refreshSpace()
    }
  }

  revoke(deviceId: string) {
    for (const item of this.waiting.slice()) if (item.deviceId === deviceId) item.settle(false)
    this.forwards.closeDevice(deviceId)
  }

  disconnectAll() {
    this.forwards.dropActive()
  }

  close() {
    if (this.closed) return
    this.closed = true
    for (const item of this.waiting.slice()) item.settle(false)
    for (const unbind of this.detach.splice(0)) unbind()
    this.disconnectAll()
  }
}
