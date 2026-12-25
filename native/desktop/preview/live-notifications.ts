import {
  ATTENTION_SETTING,
  attentionNotice,
  attentionReminder,
  attentionSetting,
  attentionSoundScenario,
  attentionTarget,
} from '@shared/attention'
import type { HostToMain } from '@shared/host-control'
import {
  isNotificationSoundScenario,
  type NotificationSoundScenario,
} from '@shared/notification-sounds'

type Attention = Extract<HostToMain, { type: 'host:attention' }>

export type DesktopUpdateNoticeStage = 'available' | 'ready'

export type NotificationEvent =
  | { event: 'badge'; count: number }
  | { event: 'sound'; scenario: NotificationSoundScenario }
  | {
      event: 'attention'
      kind: Attention['kind']
      scenario: NotificationSoundScenario
      sessionId?: string
      reminderId?: string
      taskId?: string
      relatedSessionId?: string
      level?: 'near' | 'reached' | 'reset'
    }
  | { event: 'update'; stage: DesktopUpdateNoticeStage }
  | { event: 'plugin'; plugin: string }

/** How long a plan-limit notice with the same account/window key and level counts as repeated. */
export const PLAN_LIMIT_REPEAT_MS = 30 * 60_000

const MAX_SEEN_PLAN_LIMITS = 64
const MAX_NOTIFIED_UPDATES = 64
const MAX_VERSION_CHARS = 64
const MAX_PLUGIN_LABEL_CHARS = 48

function sanitizeVersion(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (
    trimmed.length === 0 ||
    trimmed.length > MAX_VERSION_CHARS ||
    /[\p{Cc}\s\ud800-\udfff]/u.test(trimmed)
  ) {
    return null
  }
  return trimmed
}

function sanitizePluginName(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const cleaned = value
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (cleaned.length === 0) return null
  const chars = Array.from(cleaned)
  return chars.length <= MAX_PLUGIN_LABEL_CHARS
    ? cleaned
    : chars.slice(0, MAX_PLUGIN_LABEL_CHARS).join('').trim()
}

// Only signal a category, a navigable local id and a tone. Requests, credentials,
// titles, prompting text and plan account keys do not belong on the desktop pipe.
export class DesktopNotifications {
  private readonly listeners = new Set<(event: NotificationEvent) => void>()
  private readonly seenPlanLimits = new Map<string, number>()
  private readonly notifiedUpdates = new Set<string>()
  private pending = 0

  constructor(private readonly now: () => number = () => Date.now()) {}

  get badge(): number {
    return this.pending
  }

  listen(listener: (event: NotificationEvent) => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  private emit(event: NotificationEvent): void {
    for (const listener of this.listeners) listener(event)
  }

  private isRepeatedPlanLimit(key: string, level: string): boolean {
    const now = this.now()
    for (const [entry, seenAt] of this.seenPlanLimits) {
      if (now - seenAt >= PLAN_LIMIT_REPEAT_MS) this.seenPlanLimits.delete(entry)
    }
    const dedupeKey = `${key}:${level}`
    if (this.seenPlanLimits.has(dedupeKey)) return true
    if (this.seenPlanLimits.size >= MAX_SEEN_PLAN_LIMITS) {
      const oldest = this.seenPlanLimits.keys().next().value
      if (oldest !== undefined) this.seenPlanLimits.delete(oldest)
    }
    this.seenPlanLimits.set(dedupeKey, now)
    return false
  }

  handle(message: HostToMain): boolean {
    let event: NotificationEvent
    switch (message.type) {
      case 'host:badge':
        if (!Number.isSafeInteger(message.count) || message.count < 0) return true
        this.pending = message.count
        event = { event: 'badge', count: message.count }
        break
      case 'host:sound':
        if (!isNotificationSoundScenario(message.scenario)) return true
        event = { event: 'sound', scenario: message.scenario }
        break
      case 'host:attention': {
        const target = attentionTarget(message)
        if (!target || !Object.hasOwn(ATTENTION_SETTING, message.kind)) return true
        // Ensure routing setting resolves cleanly (reminders route through `permission`).
        const setting = attentionSetting(message)
        if (!setting) return true
        if (message.kind === 'plan-limit' && this.isRepeatedPlanLimit(message.key, message.level)) {
          return true
        }
        const { command } = target
        const reminder = attentionReminder(message)
        // A task can be visible in the chat as well as in the task inspector.
        // Keep this separate from sessionId so it never changes the click target.
        const relatedSessionId =
          command.kind === 'open-task' ? attentionNotice(message)?.sessionId : undefined
        event = {
          event: 'attention',
          kind: message.kind,
          scenario: attentionSoundScenario(message),
          ...(command.kind === 'open-session' && { sessionId: command.sessionId }),
          ...(reminder && { reminderId: reminder.id }),
          ...(command.kind === 'open-task' && { taskId: command.taskId }),
          ...(relatedSessionId && { relatedSessionId }),
          ...(message.kind === 'plan-limit' && { level: message.level }),
        }
        break
      }
      default:
        return false
    }
    this.emit(event)
    return true
  }

  /** Emits a desktop update notification at most once per version. */
  notifyUpdate(version: string, stage: DesktopUpdateNoticeStage = 'ready'): boolean {
    const clean = sanitizeVersion(version)
    if (!clean || (stage !== 'available' && stage !== 'ready')) return false
    if (this.notifiedUpdates.has(clean)) return false
    if (this.notifiedUpdates.size >= MAX_NOTIFIED_UPDATES) {
      const oldest = this.notifiedUpdates.values().next().value
      if (oldest !== undefined) this.notifiedUpdates.delete(oldest)
    }
    this.notifiedUpdates.add(clean)
    this.emit({ event: 'update', stage })
    return true
  }

  /** Emits a sanitized plugin notification event without forwarding untrusted body/URL text. */
  notifyPlugin(plugin: string): boolean {
    const clean = sanitizePluginName(plugin)
    if (!clean) return false
    this.emit({ event: 'plugin', plugin: clean })
    return true
  }
}
