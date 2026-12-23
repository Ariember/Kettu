// Internal AgentHost <-> live-service plugin-system boundary for GPUI desktop.
// Wires `host:plugin-system` to real OS capabilities (notifications & click callbacks,
// open file/URL, clipboard read/write with password protection, and global shortcuts),
// respects LiveSettings, never leaks sensitive data into logs or argv, and cleans up
// every child process, active notification, and global shortcut registration on close().

import type { HostToMain } from '@shared/host-control'
import {
  withoutDesktop,
  type PluginSystemAnswer,
  type PluginSystemEvent,
} from '@shared/plugin-system'
import type { SettingsFile } from '@shared/settings'
import type { AgentHost } from '../../../src/agent-host/host'
import {
  PluginSystem,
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
  notify?: (
    words: { title: string; body: string; plugin: string },
    done: { clicked(): void; closed(): void },
  ) => ShownNotice | null | Promise<ShownNotice | null>
  openUrl?: (url: string) => Promise<void>
  openFile?: (path: string, root: string) => Promise<void>
  clipboard?: PluginSystemClipboard
  registry?: GlobalShortcutRegistry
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

    this.system = new PluginSystem({
      platform: this.platform,
      supports: {
        notify: () => !this.closed && supportsNotify(),
        shortcuts: () => !this.closed && supportsShortcuts(),
      },
      notify: (words, done) => {
        if (this.closed) return null
        const current = this.settings.snapshot()
        if (!current.notifications.plugins) return null
        this.settings.notifications?.handle({ type: 'host:sound', scenario: 'turnEnded' })
        return notifyImpl(words, done)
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
      settle({ ok: false, error: 'Kettu is closing' })
      return true
    }

    const task = this.system
      .run(message.call)
      .then(
        (answer) => {
          if (this.closed) {
            settle({ ok: false, error: 'Kettu is closing' })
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

  /** Releases all plugin shortcuts when the bound AgentHost stops. */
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
    this.pending.set(key, () => settle({ ok: false, error: 'Kettu is closing' }))
    return settle
  }
}
