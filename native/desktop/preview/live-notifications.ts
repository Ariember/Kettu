import {
  ATTENTION_SETTING,
  attentionNotice,
  attentionSoundScenario,
  attentionTarget,
} from '@shared/attention'
import type { HostToMain } from '@shared/host-control'
import {
  isNotificationSoundScenario,
  type NotificationSoundScenario,
} from '@shared/notification-sounds'

type Attention = Extract<HostToMain, { type: 'host:attention' }>
type NotificationEvent =
  | { event: 'badge'; count: number }
  | { event: 'sound'; scenario: NotificationSoundScenario }
  | {
      event: 'attention'
      kind: Attention['kind']
      scenario: NotificationSoundScenario
      sessionId?: string
      taskId?: string
      relatedSessionId?: string
      level?: 'near' | 'reached' | 'reset'
    }

// Only signal a category, a navigable local id and a tone. Requests, credentials,
// titles, prompting text and plan account keys do not belong on the desktop pipe.
export class DesktopNotifications {
  private readonly listeners = new Set<(event: NotificationEvent) => void>()
  private pending = 0

  get badge(): number {
    return this.pending
  }

  listen(listener: (event: NotificationEvent) => void): () => void {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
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
        const { command } = target
        // A task can be visible in the chat as well as in the task inspector.
        // Keep this separate from sessionId so it never changes the click target.
        const relatedSessionId =
          command.kind === 'open-task' ? attentionNotice(message)?.sessionId : undefined
        event = {
          event: 'attention',
          kind: message.kind,
          scenario: attentionSoundScenario(message),
          ...(command.kind === 'open-session' && { sessionId: command.sessionId }),
          ...(command.kind === 'open-task' && { taskId: command.taskId }),
          ...(relatedSessionId && { relatedSessionId }),
          ...(message.kind === 'plan-limit' && { level: message.level }),
        }
        break
      }
      default:
        return false
    }
    for (const listener of this.listeners) listener(event)
    return true
  }
}
