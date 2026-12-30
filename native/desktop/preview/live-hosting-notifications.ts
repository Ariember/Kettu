// Bridges local AgentHost attention, waiting, seen, and live-activity events into
// HostingService's DeviceNotifications (Web Push + APNs) without swallowing desktop UI notices.
import { pushedAttention } from '@shared/attention'
import type { HostActivitySnapshot, HostToMain } from '@shared/host-control'
import {
  parseAttention,
  parseHostActivity,
  parseWaiting,
} from '../../../src/remote-host/notification-input'
import type { DeviceNotifications } from '../../../src/remote-host/notifications'
import { PreviewError } from './protocol'

const PRESENCE_KEYS = new Set(['action', 'present'])

/** Validates a narrow `{ action: 'presence', present: boolean }` desktop wire request. */
export function parseHostingPresenceRequest(data: unknown): boolean {
  if (typeof data !== 'object' || data === null || Array.isArray(data)) {
    throw new PreviewError('invalid_request')
  }
  const record = data as Record<string, unknown>
  for (const key of Object.keys(record)) {
    if (!PRESENCE_KEYS.has(key)) throw new PreviewError('unexpected_field')
  }
  if (record.action !== 'presence' || typeof record.present !== 'boolean') {
    throw new PreviewError('invalid_request')
  }
  return record.present
}

export class HostingNotificationFeed {
  private active: DeviceNotifications | null = null
  private waiting: Record<string, string[]> = {}
  private liveActivity: HostActivitySnapshot | null = null
  private present: boolean | null = null
  private closed = false

  /** Observes AgentHost messages without consuming them so desktop UI handlers still run. */
  handle(message: HostToMain): void {
    if (this.closed) return
    switch (message.type) {
      case 'host:attention': {
        const pushed = pushedAttention(message)
        if (!pushed) return
        const parsed = parseAttention(pushed)
        if (parsed) this.active?.attention(parsed)
        return
      }
      case 'host:waiting': {
        const parsed = parseWaiting(message.sessions)
        if (!parsed) return
        this.waiting = parsed
        this.active?.setWaiting(parsed)
        return
      }
      case 'host:seen': {
        if (typeof message.sessionId === 'string' && message.sessionId.length > 0) {
          this.active?.seen(message.sessionId)
        }
        return
      }
      case 'host:live-activity': {
        const parsed = parseHostActivity(message.activity)
        if (!parsed) return
        this.liveActivity = parsed
        this.active?.setActivity(parsed)
        return
      }
      default:
        return
    }
  }

  get currentPresent(): boolean | null {
    return this.present
  }

  /** Tracks whether the local desktop window is currently in front for `onlyAway` devices. */
  setPresent(present: boolean): void {
    if (this.closed || this.present === present) return
    this.present = present
    this.active?.setPresent(present)
  }

  /** Attaches an active DeviceNotifications instance and replays cached waiting/activity state. */
  attach(notifications: DeviceNotifications): () => void {
    if (this.closed) return () => {}
    this.active = notifications
    notifications.setWaiting(this.waiting)
    if (this.liveActivity) notifications.setActivity(this.liveActivity)
    if (this.present !== null) notifications.setPresent(this.present)
    return () => {
      if (this.active === notifications) this.active = null
    }
  }

  close(): void {
    this.closed = true
    this.active = null
    this.waiting = {}
    this.liveActivity = null
    this.present = null
  }
}
