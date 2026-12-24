// What plugins ask of the system: the agent host passes a script's call on, checked, and this
// runs it through injected OS handlers, or says why not in words for the plugin's author.
// Adapted from Kettu's main-process plugin-system coordinator without Electron dependencies.

import { pluginSlotKey, type PluginSlotKey } from '@shared/plugin-slot-key'
import type { Stats } from 'node:fs'
import { realpath, stat } from 'node:fs/promises'
import path from 'node:path'
import { defaultStopShortcut } from '@shared/computer-use'
import type { Platform } from '@shared/platform'
import {
  NO_SYSTEM,
  openableUrl,
  pluginShortcut,
  pluginSystemCall,
  PLUGIN_CLIPBOARD_CHARS,
  type PluginSystemAnswer,
  type PluginSystemCall,
  type PluginSystemEvent,
} from '@shared/plugin-system'
import {
  findToggleWindowConflict,
  shortcutsEquivalentOnPlatform,
  toElectronAccelerator,
  type CustomShortcutOverrides,
} from '@shared/shortcuts'
import { normalizeWindowsUrlPathname } from '@shared/windows-path'
import { normalizeWslUncPath, stripWindowsExtendedPrefix } from '@shared/wsl-path'
import type { Env } from '../agent-host/find-command'
import { isInside } from '../agent-host/paths'
import { isBlockedExecutablePath, isLocalAbsolutePath } from './executable-path'
import { createLogger } from './log'

const log = createLogger('plugin-system')

/** The format password managers mark what they copy with on macOS, so no clipboard history keeps it. */
export const CONCEALED_CLIPBOARD_FORMAT =
  'electron application/osclipboard;format="org.nspasteboard.ConcealedType"'

export interface PluginNoticeWords {
  title: string
  body: string
  /** The plugin's own title. */
  plugin: string
  /** Which of the plugin's kinds it is of; null for one without. */
  kind: PluginSlotKey | null
}

/** The most notifications of one plugin kept on screen; the oldest goes first. */
const MAX_SHOWN = 20
const OPEN_FILE_MAX_CHARS = 4_096
const POSIX_EXEC_MASK = 0o111

export interface ShownNotice {
  close(): void
}

export interface GlobalShortcutRegistry {
  register(accelerator: string, callback: () => void): boolean | Promise<boolean>
  unregister(accelerator: string): void | Promise<void>
  isRegistered(accelerator: string): boolean
}

export interface PluginSystemClipboard {
  readText(): Promise<string>
  writeText(text: string): Promise<void>
  has?(format: string): Promise<boolean>
  /** Cross-platform password-manager concealment check (e.g. macOS ConcealedType or Windows privacy formats). */
  isConcealed?(): Promise<boolean>
}

export interface PluginSystemDeps {
  platform: NodeJS.Platform
  /** Where the system's own notifications, shortcuts and so on cannot be had now. */
  supports: { notify(): boolean; shortcuts(): boolean }
  /** Shows a notification as the user's settings have it; null when they keep it away. */
  notify(
    words: PluginNoticeWords,
    done: { clicked(): void; closed(): void },
  ): ShownNotice | null | Promise<ShownNotice | null>
  openUrl(url: string): Promise<void>
  /** Opens a file that is inside `root` and runs nothing; throws for any other. */
  openFile(path: string, root: string): Promise<void>
  clipboard: PluginSystemClipboard
  registry: GlobalShortcutRegistry
  /** The combinations the user has for Kettu itself. */
  ownShortcuts(): {
    overrides: CustomShortcutOverrides
    toggleWindow: string
    captureArea: string
    stop: string
  }
  tell(event: PluginSystemEvent): void
  /** Brings Kettu's window forward, for a click the plugin does not answer. */
  showKettu(): void
}

/** Whether the desktop process runs inside a Linux Wayland session. */
export function isWaylandSession(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
): boolean {
  if (platform !== 'linux') return false
  const type = env.XDG_SESSION_TYPE?.toLowerCase()
  if (type === 'wayland') return true
  if (type === 'x11') return false
  return Boolean(env.WAYLAND_DISPLAY)
}

/** An empty Computer use stop shortcut means the platform's default. */
export function stopAccelerator(shortcut: string, platform: NodeJS.Platform): string {
  return shortcut || defaultStopShortcut(platform)
}

/** Formats a plugin notification title matching `notifications.fromPlugin`. */
export function formatPluginNotificationTitle(plugin: string, title: string): string {
  return `${plugin} \u00b7 ${title}`
}

export interface OpenPluginFileOptions {
  platform?: Platform
  env?: Env
  /** Lowercased registered local WSL 2 distribution names allowed on Windows. */
  allowedWslDistros?: ReadonlySet<string>
  stat?(file: string): Promise<Pick<Stats, 'isFile' | 'isDirectory' | 'mode'>>
  realpath?(file: string): Promise<string>
  /** Launches an already validated, canonical, regular, non-executable file. */
  openPath(file: string): Promise<void>
}

function validateLocalPluginPath(
  value: unknown,
  platform: Platform,
  allowedWslDistros?: ReadonlySet<string>,
): string {
  if (typeof value !== 'string' || value.length === 0 || value.length > OPEN_FILE_MAX_CHARS) {
    throw new Error('invalid_path')
  }
  if (value.includes('\0')) throw new Error('invalid_path')
  const normalized = platform === 'win32' ? normalizeWindowsUrlPathname(value) : value
  if (
    normalized.length === 0 ||
    normalized.length > OPEN_FILE_MAX_CHARS ||
    normalized.includes('\0')
  ) {
    throw new Error('invalid_path')
  }
  if (!isLocalAbsolutePath(normalized, platform, { allowedWslDistros })) {
    throw new Error('invalid_path')
  }
  return normalized
}

function normalizeResolvedLocalPath(
  resolved: string,
  platform: Platform,
  allowedWslDistros?: ReadonlySet<string>,
): string {
  if (platform !== 'win32') return resolved
  if (allowedWslDistros && allowedWslDistros.size > 0) {
    return normalizeWslUncPath(resolved, allowedWslDistros)
  }
  return stripWindowsExtendedPrefix(resolved)
}

/**
 * Verifies that `target` is an existing regular non-executable file strictly inside `root`
 * after canonical `realpath` resolution, then opens it via `options.openPath`.
 * Errors intentionally carry generic codes and never embed raw file paths.
 */
export async function openPluginFile(
  target: unknown,
  root: unknown,
  options: OpenPluginFileOptions,
): Promise<void> {
  const platform = options.platform ?? (process.platform as Platform)
  const env = options.env ?? process.env
  const statFn = options.stat ?? stat
  const realpathFn = options.realpath ?? realpath

  const checked = validateLocalPluginPath(target, platform, options.allowedWslDistros)
  const checkedRoot = validateLocalPluginPath(root, platform, options.allowedWslDistros)

  let resolved: string
  let canonicalRoot: string
  try {
    resolved = normalizeResolvedLocalPath(
      await realpathFn(checked),
      platform,
      options.allowedWslDistros,
    )
    canonicalRoot = normalizeResolvedLocalPath(
      await realpathFn(checkedRoot),
      platform,
      options.allowedWslDistros,
    )
  } catch {
    throw new Error('file_not_openable')
  }

  if (
    !isLocalAbsolutePath(resolved, platform, {
      allowedWslDistros: options.allowedWslDistros,
      allowLegacyWslPrefix: true,
    }) ||
    !isLocalAbsolutePath(canonicalRoot, platform, {
      allowedWslDistros: options.allowedWslDistros,
      allowLegacyWslPrefix: true,
    })
  ) {
    throw new Error('file_not_openable')
  }

  let rootInfo: Pick<Stats, 'isFile' | 'isDirectory' | 'mode'>
  try {
    rootInfo = await statFn(canonicalRoot)
  } catch {
    throw new Error('file_not_openable')
  }
  if (!rootInfo.isDirectory() || !isInside(resolved, canonicalRoot, platform)) {
    throw new Error('file_not_openable')
  }

  let info: Pick<Stats, 'isFile' | 'isDirectory' | 'mode'>
  try {
    info = await statFn(resolved)
  } catch {
    throw new Error('file_not_openable')
  }
  if (!info.isFile() || info.isDirectory()) {
    throw new Error('file_not_openable')
  }

  // Check both requested and canonical paths so symlinks cannot disguise blocked extensions,
  // and refuse files with POSIX execute bits on macOS/Linux.
  const hasPosixExecBit = platform !== 'win32' && (info.mode & POSIX_EXEC_MASK) !== 0
  if (
    hasPosixExecBit ||
    isBlockedExecutablePath(checked, platform, env) ||
    isBlockedExecutablePath(resolved, platform, env)
  ) {
    throw new Error('file_executable')
  }

  const normalizedTarget = platform === 'win32' ? path.win32.normalize(resolved) : resolved
  await options.openPath(normalizedTarget)
}

interface PendingShortcut {
  pluginId: string
  shortcut: string
  cancelled: boolean
}

export class PluginSystem {
  private readonly shown = new Map<string, ShownNotice>()
  private readonly noticeTokens = new Map<string, number>()
  /** The plugin that holds each combination, by what the system knows it as. */
  private readonly held = new Map<string, { pluginId: string; shortcut: string }>()
  private readonly pendingShortcuts = new Map<string, PendingShortcut>()
  private noticeSeq = 0
  private shortcutEpoch = 0
  private disposed = false

  constructor(private readonly deps: PluginSystemDeps) {}

  /** Answers one call of the host; `value` is not trusted to be one. */
  async run(value: unknown): Promise<PluginSystemAnswer> {
    if (this.disposed) return { ok: false, error: 'Kettu is closing' }
    const call = pluginSystemCall(value)
    if (!call) return { ok: false, error: 'Kettu refused it: that is not something it does.' }
    try {
      return { ok: true, value: await this.answer(call) }
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error)
      return { ok: false, error: message || 'The computer could not complete the request' }
    }
  }

  /** The host is gone, and every script with it. */
  hostStopped(): Promise<void> {
    // Retire pending and displayed callbacks before another host can reuse a plugin id.
    this.noticeTokens.clear()
    for (const key of [...this.shown.keys()]) this.close(key)
    this.shortcutEpoch += 1
    for (const pending of this.pendingShortcuts.values()) pending.cancelled = true
    const accelerators = [...this.held.keys()]
    const cleanups: Promise<void>[] = []
    for (const accelerator of accelerators) {
      cleanups.push(this.free(accelerator))
    }
    return Promise.all(cleanups).then(() => undefined)
  }

  async dispose(): Promise<void> {
    this.disposed = true
    await this.hostStopped()
  }

  private async answer(
    call: PluginSystemCall,
  ): Promise<Extract<PluginSystemAnswer, { ok: true }>['value']> {
    const { deps } = this
    switch (call.kind) {
      case 'abilities':
        return {
          ...NO_SYSTEM,
          notify: deps.supports.notify(),
          open: true,
          clipboard: true,
          shortcuts: deps.supports.shortcuts(),
        }
      case 'notify':
        return this.notify(call)
      case 'open-url': {
        const safeUrl = openableUrl(call.url)
        if (!safeUrl) {
          throw new Error('Kettu refused it: that is not something it does.')
        }
        await deps.openUrl(safeUrl)
        return null
      }
      case 'open-file':
        await deps.openFile(call.path, call.root).catch(() => {
          log.warn('Did not open a file for a plugin')
          throw new Error(
            'Kettu cannot open that: it takes a file that exists inside the folder, and never a ' +
              'program, a script or a folder',
          )
        })
        return null
      case 'clipboard-read': {
        const concealed = deps.clipboard.isConcealed
          ? await deps.clipboard.isConcealed()
          : deps.platform === 'darwin' && deps.clipboard.has
            ? await deps.clipboard.has(CONCEALED_CLIPBOARD_FORMAT)
            : false
        if (concealed) {
          throw new Error('The clipboard holds a password, which plugins cannot read')
        }
        const text = await deps.clipboard.readText()
        if (text.length > PLUGIN_CLIPBOARD_CHARS) {
          throw new Error(`The clipboard holds more than ${PLUGIN_CLIPBOARD_CHARS} characters`)
        }
        return text
      }
      case 'clipboard-write':
        await deps.clipboard.writeText(call.text)
        return null
      case 'shortcut-register':
        await this.register(call.pluginId, call.accelerator)
        return null
      case 'shortcut-unregister':
        await this.unregister(call.pluginId, call.accelerator)
        return null
    }
  }

  private async notify(call: Extract<PluginSystemCall, { kind: 'notify' }>): Promise<boolean> {
    if (!this.deps.supports.notify()) {
      throw new Error('This computer shows no notifications; system.available() tells beforehand')
    }
    const { pluginId, id } = call
    const key = `${pluginId}:${id}`
    this.close(key)
    const own = [...this.shown.keys()].filter((each) => each.startsWith(`${pluginId}:`))
    for (const old of own.slice(0, Math.max(0, own.length - MAX_SHOWN + 1))) this.close(old)

    const token = ++this.noticeSeq
    this.noticeTokens.set(key, token)
    let notice: ShownNotice | null = null
    let settled = false
    const forget = (): void => {
      if (this.shown.get(key) === notice) this.shown.delete(key)
      if (this.noticeTokens.get(key) === token) this.noticeTokens.delete(key)
    }

    notice = await this.deps.notify(
      {
        title: call.title,
        body: call.body,
        plugin: call.plugin,
        kind: call.noticeKind === undefined ? null : pluginSlotKey(pluginId, call.noticeKind),
      },
      {
        clicked: () => {
          if (settled || this.disposed || this.noticeTokens.get(key) !== token) return
          settled = true
          forget()
          if (call.answers) this.deps.tell({ kind: 'notification-clicked', pluginId, id })
          else this.deps.showKettu()
        },
        closed: () => {
          if (settled) return
          settled = true
          forget()
        },
      },
    )

    if (!notice) {
      if (this.noticeTokens.get(key) === token) this.noticeTokens.delete(key)
      return false
    }
    if (this.disposed || this.noticeTokens.get(key) !== token) {
      try {
        notice.close()
      } catch {
        // Ignore cleanup errors for stale notices.
      }
      return false
    }
    this.shown.set(key, notice)
    return true
  }

  private close(key: string): void {
    const notice = this.shown.get(key)
    this.shown.delete(key)
    this.noticeTokens.delete(key)
    try {
      notice?.close()
    } catch {
      // Ignore close errors for already-dismissed notifications.
    }
  }

  private async register(pluginId: string, shortcut: string): Promise<void> {
    const { platform, registry } = this.deps
    if (!this.deps.supports.shortcuts()) {
      throw new Error(
        'This desktop lets no app hold a combination for every app; system.available() tells beforehand',
      )
    }
    // Checked again for this computer, since a combination may be the system's own only here.
    const checked = pluginShortcut(shortcut, platform)
    if ('error' in checked) throw new Error(checked.error)
    const own = this.deps.ownShortcuts()
    const conflict =
      findToggleWindowConflict(shortcut, own.overrides, platform, {
        stopShortcut: own.stop,
        captureAreaShortcut: own.captureArea,
      }) !== null ||
      (own.toggleWindow !== '' &&
        shortcutsEquivalentOnPlatform(shortcut, own.toggleWindow, platform))
    if (conflict) throw new Error(`Kettu uses ${shortcut} itself. Let the user pick another one`)
    const accelerator = toElectronAccelerator(shortcut, platform)
    const holder = this.held.get(accelerator)
    if (holder?.pluginId === pluginId) return
    const taken = `${shortcut} is taken by another app or plugin. Let the user pick another one`
    const inflight = this.pendingShortcuts.get(accelerator)
    if (holder || inflight || registry.isRegistered(accelerator)) throw new Error(taken)

    const epoch = this.shortcutEpoch
    const pending: PendingShortcut = { pluginId, shortcut, cancelled: false }
    this.pendingShortcuts.set(accelerator, pending)
    let done: boolean
    try {
      done = await registry.register(accelerator, () => {
        if (this.disposed) return
        const current = this.held.get(accelerator)
        if (!current || current.pluginId !== pluginId) return
        this.deps.tell({ kind: 'shortcut', pluginId, accelerator: current.shortcut })
      })
    } finally {
      if (this.pendingShortcuts.get(accelerator) === pending) {
        this.pendingShortcuts.delete(accelerator)
      }
    }

    if (!done) throw new Error(taken)
    if (this.disposed || epoch !== this.shortcutEpoch || pending.cancelled) {
      await this.freeRegistered(accelerator)
      if (this.disposed) throw new Error('Kettu is closing')
      return
    }
    this.held.set(accelerator, { pluginId, shortcut })
  }

  private async unregister(pluginId: string, shortcut: string | undefined): Promise<void> {
    for (const pending of this.pendingShortcuts.values()) {
      if (pending.pluginId !== pluginId) continue
      if (shortcut === undefined || pending.shortcut === shortcut) {
        pending.cancelled = true
      }
    }
    const cleanups: Promise<void>[] = []
    for (const [accelerator, holder] of [...this.held]) {
      if (holder.pluginId !== pluginId) continue
      if (shortcut === undefined || holder.shortcut === shortcut) {
        cleanups.push(this.free(accelerator))
      }
    }
    await Promise.all(cleanups)
  }

  private free(accelerator: string): Promise<void> {
    this.held.delete(accelerator)
    return this.freeRegistered(accelerator)
  }

  private async freeRegistered(accelerator: string): Promise<void> {
    try {
      await this.deps.registry.unregister(accelerator)
    } catch {
      log.warn('Could not free a plugin shortcut')
    }
  }
}
