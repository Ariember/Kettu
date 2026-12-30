// Internal AgentHost <-> live-service plugin-system boundary for GPUI desktop.
// Wires `host:plugin-system` to real OS capabilities (notifications & click callbacks,
// open file/URL, clipboard read/write with password protection, and global shortcuts),
// respects LiveSettings, never leaks sensitive data into logs or argv, and cleans up
// every child process, active notification, and global shortcut registration on close().

import type { HostToMain } from '@shared/host-control'
import type { NotificationSoundPreset } from '@shared/notification-sounds'
import { pluginNoticeShown } from '@shared/plugin-notice-choices'
import {
  withoutDesktop,
  type PluginSystemAnswer,
  type PluginSystemEvent,
} from '@shared/plugin-system'
import type { SettingsFile } from '@shared/settings'
import type { AgentHost } from '../../../src/agent-host/host'
import {
  PluginSystem,
  formatPluginNotificationTitle,
  isWaylandSession,
  stopAccelerator,
  type GlobalShortcutRegistry,
  type PluginSystemClipboard,
  type ShownNotice,
} from '../../../src/host-services/plugin-system'
import type { DesktopNotifications } from './live-notifications'
import {
  createLivePluginSystemOs,
  type LivePluginSystemOsBackend,
  type LivePluginSystemOsOptions,
} from './live-plugin-system-os'

export type PluginSystemCallHost =
  | Pick<AgentHost, 'pluginSystem'>
  | {
      pluginSystem?: Pick<AgentHost['pluginSystem'], 'answered' | 'happened'>
      pluginSystemResult?(callId: number, answer: PluginSystemAnswer): void
      pluginSystemEvent?(event: PluginSystemEvent): void
    }

export interface LivePluginSystemSettings {
  snapshot(): SettingsFile
  notifications?: Pick<DesktopNotifications, 'handle'>
}

export interface LivePluginSystemOptions extends Omit<LivePluginSystemOsOptions, 'signal'> {
  supports?: { notify?(): boolean; shortcuts?(): boolean }
  noticeSupport?: (check: () => boolean) => void
  noticeBackground?: () => Promise<boolean>
  noticeTone?: (preset: NotificationSoundPreset) => void
  notify?: (
    words: { title: string; body: string; plugin: string },
    done: { clicked(): void; closed(): void },
  ) => ShownNotice | null | Promise<ShownNotice | null>
  openUrl?: (url: string) => Promise<void>
  openFile?: (path: string, root: string) => Promise<void>
  clipboard?: PluginSystemClipboard
  registry?: GlobalShortcutRegistry
}

type DesktopRequest =
  | { op: 'noticeSupport'; enabled: boolean }
  | { op: 'noticeBackground' }
  | { op: 'noticeTone'; preset: NotificationSoundPreset }
  | { op: 'register'; accelerator: string }
  | { op: 'notify'; title: string; body: string }
  | { op: 'release' }
type DesktopEmitter = (request: DesktopRequest & { key: number }) => void

// Only the local desktop owns the native event loop. Keys never identify plugins
// on the wire and are never reused for replacements or timed-out registrations.
export class PluginDesktopBridge {
  private emit?: DesktopEmitter
  private supported?: () => boolean
  announceSupport(): void {
    if (this.supported)
      this.emit?.({ op: 'noticeSupport', key: ++this.seq, enabled: this.supported() })
  }
  private seq = 0
  private readonly pending = new Map<number, (ok: boolean) => void>()
  private readonly keys = new Map<string, number>()
  private readonly callbacks = new Map<
    number,
    { op: 'register' | 'notify'; callback: (clicked: boolean) => void }
  >()

  bind(emit: DesktopEmitter): void {
    this.emit = emit
  }

  close(): void {
    for (const resolve of this.pending.values()) resolve(false)
    for (const key of this.callbacks.keys()) this.release(key)
    this.keys.clear()
    this.emit = undefined
  }

  private release(key: number): void {
    if (!this.callbacks.delete(key)) return
    this.emit?.({ op: 'release', key })
  }

  private request(
    key: number,
    request: Extract<DesktopRequest, { op: 'notify' | 'register' | 'noticeBackground' }>,
    callback?: (clicked: boolean) => void,
  ): Promise<boolean> {
    const emit = this.emit
    if (!emit || this.callbacks.size >= 256 || this.pending.size >= 256)
      return Promise.resolve(false)
    if (request.op !== 'noticeBackground') {
      if (!callback) return Promise.resolve(false)
      this.callbacks.set(key, { op: request.op, callback })
    }
    return new Promise<boolean>((resolve) => {
      const timer = setTimeout(() => finish(false), 5000)
      timer.unref()
      const finish = (ok: boolean) => {
        clearTimeout(timer)
        this.pending.delete(key)
        if (!ok) this.release(key)
        resolve(ok)
      }
      this.pending.set(key, finish)
      emit({ ...request, key })
    })
  }

  receive(data: unknown): boolean {
    if (!data || typeof data !== 'object') return false
    const { key, event } = data as Record<string, unknown>
    if (typeof key !== 'number' || !Number.isSafeInteger(key)) return false
    if (event === 'ready' || event === 'failed') {
      this.pending.get(key)?.(event === 'ready')
    } else {
      const entry = this.callbacks.get(key)
      if (!entry || this.pending.has(key)) return false
      if (entry.op === 'register' && event === 'pressed') {
        entry.callback(true)
      } else if (entry.op === 'notify' && (event === 'clicked' || event === 'closed')) {
        this.callbacks.delete(key)
        entry.callback(event === 'clicked')
      } else return false
    }
    return true
  }

  readonly registry: GlobalShortcutRegistry = {
    register: async (accelerator, callback) => {
      if (this.keys.has(accelerator)) return false
      const key = ++this.seq
      this.keys.set(accelerator, key)
      const ok = await this.request(key, { op: 'register', accelerator }, callback)
      if (this.keys.get(accelerator) !== key) return false
      if (!ok) this.keys.delete(accelerator)
      return ok
    },
    unregister: (accelerator) => {
      const key = this.keys.get(accelerator)
      this.keys.delete(accelerator)
      if (key !== undefined) {
        this.pending.get(key)?.(false)
        this.release(key)
      }
    },
    isRegistered: (accelerator) => this.keys.has(accelerator),
  }

  options(platform: NodeJS.Platform, env: NodeJS.ProcessEnv): LivePluginSystemOptions {
    const preferences: LivePluginSystemOptions = {
      noticeSupport: (check) => {
        this.supported = check
      },
      noticeBackground: () => this.request(++this.seq, { op: 'noticeBackground' }),
      noticeTone: (preset) => this.emit?.({ op: 'noticeTone', key: ++this.seq, preset }),
    }
    // Windows still uses the OS worker for both notifications and shortcut registration.
    if (platform !== 'linux' && platform !== 'darwin') return preferences
    return {
      ...preferences,
      registry: this.registry,
      supports: {
        shortcuts: () =>
          Boolean(
            this.emit &&
            (platform === 'darwin' || (env.DISPLAY?.trim() && !isWaylandSession(platform, env))),
          ),
        notify: () =>
          Boolean(this.emit && (platform === 'darwin' || env.DISPLAY || env.WAYLAND_DISPLAY)),
      },
      notify: async (words, done) => {
        const key = ++this.seq
        const title = formatPluginNotificationTitle(words.plugin, words.title)
        const ok = await this.request(key, { op: 'notify', title, body: words.body }, (clicked) => {
          if (clicked) done.clicked()
          else done.closed()
        })
        return ok ? { close: () => this.release(key) } : null
      },
    }
  }
}

function sendPluginSystemResult(
  host: Partial<PluginSystemCallHost>,
  callId: number,
  answer: PluginSystemAnswer,
): void {
  try {
    if ('pluginSystemResult' in host && typeof host.pluginSystemResult === 'function') {
      host.pluginSystemResult(callId, answer)
      return
    }
    host.pluginSystem?.answered(callId, answer)
  } catch {
    // Ignore disconnected host errors.
  }
}

function sendPluginSystemEvent(
  host: Partial<PluginSystemCallHost>,
  event: PluginSystemEvent,
): void {
  try {
    if ('pluginSystemEvent' in host && typeof host.pluginSystemEvent === 'function') {
      host.pluginSystemEvent(event)
      return
    }
    host.pluginSystem?.happened(event)
  } catch {
    // Ignore disconnected host errors.
  }
}

/**
 * Standalone / unbound fallback: always refuses `host:plugin-system` with `withoutDesktop`
 * so no host callId ever hangs without a live desktop binding.
 */
export function answerUnboundPluginSystemCall(
  host: Partial<PluginSystemCallHost>,
  message: HostToMain,
): boolean {
  if (message.type !== 'host:plugin-system') return false
  if (!Number.isSafeInteger(message.callId)) return true
  sendPluginSystemResult(host, message.callId, withoutDesktop(message.call))
  return true
}

export class LivePluginSystem {
  private readonly platform: NodeJS.Platform
  private readonly shutdown = new AbortController()
  private readonly os: LivePluginSystemOsBackend
  private readonly system: PluginSystem
  private readonly pending = new Map<string, () => void>()
  private readonly inFlight = new Set<Promise<void>>()
  private boundHost: PluginSystemCallHost | null = null
  private closed = false
  private closePromise: Promise<void> | null = null
  private seq = 0

  constructor(
    private readonly settings: LivePluginSystemSettings,
    options: LivePluginSystemOptions = {},
  ) {
    this.platform = options.platform ?? process.platform
    this.os = createLivePluginSystemOs({
      platform: this.platform,
      env: options.env,
      parentPid: options.parentPid,
      timeoutMs: options.timeoutMs,
      runCommand: options.runCommand,
      fileExists: options.fileExists,
      spawnWorker: options.spawnWorker,
      showKettu: options.showKettu,
      signal: this.shutdown.signal,
    })

    const notifyImpl = options.notify ?? this.os.notify
    const supportsNotify = options.supports?.notify ?? this.os.supports.notify
    const supportsShortcuts = options.supports?.shortcuts ?? this.os.supports.shortcuts

    options.noticeSupport?.(() => !this.closed && supportsNotify())
    this.system = new PluginSystem({
      platform: this.platform,
      supports: {
        notify: () => !this.closed && supportsNotify(),
        shortcuts: () => !this.closed && supportsShortcuts(),
      },
      notify: async (words, done) => {
        if (this.closed) return null
        const current = this.settings.snapshot()
        const kind = words.kind
        if (!pluginNoticeShown(current, kind, false)) return null
        // Only a background-only kind needs a round trip to the native window. A missing
        // or timed-out reply must never let a foreground notification through.
        const background =
          kind !== null && current.notifications.pluginKinds[kind]?.when === 'background'
            ? (await options.noticeBackground?.()) === true
            : false
        const choice = pluginNoticeShown(this.settings.snapshot(), kind, !background)
        if (!choice || this.closed) return null
        const shown = await notifyImpl(words, done)
        if (shown && !this.closed) {
          if (choice.sound === undefined)
            this.settings.notifications?.handle({ type: 'host:sound', scenario: 'turnEnded' })
          else if (choice.sound !== 'none') options.noticeTone?.(choice.sound)
        }
        return shown
      },
      openUrl: options.openUrl ?? this.os.openUrl,
      openFile: options.openFile ?? this.os.openFile,
      clipboard: options.clipboard ?? this.os.clipboard,
      registry: options.registry ?? this.os.registry,
      ownShortcuts: () => {
        const { shortcuts, computerUse } = this.settings.snapshot()
        return {
          overrides: shortcuts.overrides,
          toggleWindow: shortcuts.toggleWindow,
          captureArea: shortcuts.captureArea,
          stop: stopAccelerator(computerUse.stopShortcut, this.platform),
        }
      },
      tell: (event) => {
        if (this.closed || !this.boundHost) return
        sendPluginSystemEvent(this.boundHost, event)
      },
      showKettu: () => {
        if (this.closed) return
        this.os.showKettu()
      },
    })
  }

  /** Handles `host:plugin-system` messages from AgentHost and returns whether the message was claimed. */
  handle(host: PluginSystemCallHost, message: HostToMain): boolean {
    if (message.type !== 'host:plugin-system') return false
    if (!Number.isSafeInteger(message.callId)) return true

    if (this.boundHost !== null && this.boundHost !== host) {
      void this.system.hostStopped()
    }
    this.boundHost = host

    const settle = this.createSettler(host, message.callId)
    if (this.closed) {
      settle({ ok: false, error: 'Oinas is closing' })
      return true
    }

    const task = this.system
      .run(message.call)
      .then(
        (answer) => {
          if (this.closed) {
            settle({ ok: false, error: 'Oinas is closing' })
            return
          }
          settle(answer)
        },
        () => {
          settle({ ok: false, error: 'The computer could not complete the request' })
        },
      )
      .finally(() => {
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
    return true
  }

  /** Releases plugin shortcuts and notifications when the bound AgentHost stops. */
  async hostStopped(): Promise<void> {
    this.boundHost = null
    await this.system.hostStopped()
  }

  /** Cleans up all in-flight calls, notifications, global shortcuts, and helper child processes. */
  close(): Promise<void> {
    if (this.closePromise) return this.closePromise
    this.closed = true
    this.boundHost = null
    this.shutdown.abort()

    for (const settle of [...this.pending.values()]) settle()
    this.pending.clear()

    this.closePromise = (async () => {
      await Promise.allSettled([this.system.dispose(), ...this.inFlight])
      await this.os.close()
    })()
    return this.closePromise
  }

  private createSettler(
    host: PluginSystemCallHost,
    callId: number,
  ): (answer: PluginSystemAnswer) => void {
    const key = `plugin-system:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: PluginSystemAnswer): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      sendPluginSystemResult(host, callId, answer)
    }
    this.pending.set(key, () => settle({ ok: false, error: 'Oinas is closing' }))
    return settle
  }
}
