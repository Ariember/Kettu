// Internal AgentHost <-> live-service desktop call boundary for GPUI.
// Never expose raw host errors, credentials, profile paths or out-of-domain
// settings. Keep browser unavailable and enforce strict allowlists + exact-once
// callId settlement across failures and disconnects.
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { BROWSER_UNAVAILABLE } from '@shared/browser'
import type {
  HostToMain,
  SettingsCallAnswer,
  SettingsSnapshot,
  ThemeCallAnswer,
} from '@shared/host-control'
import type { MarketServer, MarketSkill } from '@shared/marketplace'
import { pluginItem } from '@shared/plugins'
import { DEFAULT_SETTINGS, type SettingsFile } from '@shared/settings'
import { BUILTIN_THEME_ID } from '@shared/themes'
import type { AgentHost } from '../../../src/agent-host/host'
import { PreviewError } from './protocol'

export type DesktopCallHost = Pick<
  AgentHost,
  'browserResult' | 'openBrowserResult' | 'settingsResult' | 'themeResult'
>

export interface LiveSettingsBridge {
  snapshot(): SettingsFile
  trustedSnapshot?(): SettingsFile
  readTrustedSnapshot?(): Promise<SettingsFile>
  handle(id: number, token: number, data: unknown): Promise<unknown>
  applyExternalPatch?(patch: unknown): Promise<unknown>
  applyPluginMarketplaceEdit?(edit: unknown): Promise<void>
}

// Mirrors LiveSettings' owned sections so internal reads reflect the real GPUI
// profile without ever projecting proxies, remote relays, MCP headers, binaries,
// addedAgents configDir paths or other out-of-domain fields.
const READABLE_FIELDS = {
  general: [
    'language',
    'defaultAgent',
    'sendKey',
    'runningSend',
    'restoreLastSession',
    'confirmQuitWhileRunning',
    'sessionTitles',
    'promptSuggestions',
    'lightModel',
    'localizeUpstreamTitles',
    'sessionTitleConstraints',
    'thinkingTranslationModel',
    'continueAfterLimit',
    'autoSwitchAccountOnLimit',
    'autoArchiveFinishedSessions',
    'autoResumeAfterUpdate',
    'strictPermissions',
  ],
  idleSessions: ['release', 'outOfView', 'inView', 'limit'],
  startedSessions: ['working', 'reports', 'unarchived'],
  appearance: [
    'theme',
    'textSize',
    'codeSize',
    'conversationWidth',
    'codeBlockWrap',
    'zoom',
    'sidebarHover',
    'sidebarAutoFollow',
    'closeSidePanelWithLastTab',
    'sidebarHidden',
    'fonts',
    'effortGlow',
    'effortStyle',
    'reduceMotion',
  ],
  thread: [
    'restorePromptOnCancel',
    'restoreAttachmentsOnCancel',
    'guidedQuestions',
    'autoExpandTools',
    'autoCollapseAfterTurn',
    'promptCacheExpiryNotice',
    'confirmLinks',
    'thoughtExpand',
  ],
  notifications: ['permission', 'turnEnded', 'error', 'sound', 'badge'],
  shortcuts: ['overrides'],
  git: ['backgroundFetch', 'newSessionWorkspace'],
  terminal: ['fontSize', 'ctrlCopyPaste'],
  usage: ['fromComputer', 'sidebar', 'limits', 'tokenUnit', 'indicators'],
  cloud: ['enabled'],
} as const satisfies { [K in keyof SettingsFile]?: readonly (keyof SettingsFile[K])[] }

// Strict intersection of LiveSettings' editable domain and non-sensitive
// catalog rows (`access: 'change'`). Excludes security-boundary rows (e.g.
// general.strictPermissions), info/list-only rows (lightModel,
// thinkingTranslationModel, shortcuts.overrides, usage.limits/indicators),
// plugin/marketplace mutations, agents, proxies, remote, browser and paths.
const CHANGEABLE_FIELDS = {
  general: [
    'language',
    'defaultAgent',
    'sendKey',
    'runningSend',
    'restoreLastSession',
    'confirmQuitWhileRunning',
    'sessionTitles',
    'promptSuggestions',
    'localizeUpstreamTitles',
    'sessionTitleConstraints',
    'continueAfterLimit',
    'autoSwitchAccountOnLimit',
    'autoArchiveFinishedSessions',
    'autoResumeAfterUpdate',
  ],
  idleSessions: ['release', 'outOfView', 'inView', 'limit'],
  startedSessions: ['working', 'reports', 'unarchived'],
  appearance: [
    'theme',
    'textSize',
    'codeSize',
    'conversationWidth',
    'codeBlockWrap',
    'zoom',
    'sidebarHover',
    'sidebarAutoFollow',
    'closeSidePanelWithLastTab',
    'sidebarHidden',
    'fonts',
    'effortGlow',
    'effortStyle',
    'reduceMotion',
  ],
  thread: [
    'restorePromptOnCancel',
    'restoreAttachmentsOnCancel',
    'guidedQuestions',
    'autoExpandTools',
    'autoCollapseAfterTurn',
    'promptCacheExpiryNotice',
    'confirmLinks',
    'thoughtExpand',
  ],
  notifications: ['permission', 'turnEnded', 'error', 'sound', 'badge'],
  git: ['backgroundFetch', 'newSessionWorkspace'],
  terminal: ['fontSize', 'ctrlCopyPaste'],
  usage: ['fromComputer', 'sidebar', 'tokenUnit'],
  cloud: ['enabled'],
} as const satisfies { [K in keyof SettingsFile]?: readonly (keyof SettingsFile[K])[] }

type ReadableSection = keyof typeof READABLE_FIELDS
type ChangeableSection = keyof typeof CHANGEABLE_FIELDS

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function safeSettingsSnapshot(raw: SettingsFile): SettingsSnapshot {
  if (!isPlainObject(raw)) throw new Error('invalid_snapshot')
  const file = structuredClone(DEFAULT_SETTINGS)
  for (const section of Object.keys(READABLE_FIELDS) as ReadableSection[]) {
    const source: unknown = raw[section]
    if (!isPlainObject(source)) continue
    const target = file[section] as unknown as Record<string, unknown>
    for (const key of READABLE_FIELDS[section] as readonly string[]) {
      if (Object.hasOwn(source, key) && source[key] !== undefined) {
        target[key] = structuredClone(source[key])
      }
    }
  }
  if (isPlainObject(raw.initialSetup)) {
    file.initialSetup = { done: raw.initialSetup.done === true }
  }
  if (Array.isArray(raw.disabledAgents)) {
    file.disabledAgents = raw.disabledAgents.filter(
      (id): id is AgentId => isAgentId(id) && harnessOf(id) !== 'fake-agent',
    )
  }
  if (isPlainObject(raw.startModes)) {
    const modes: Partial<Record<AgentId, string>> = {}
    for (const [id, mode] of Object.entries(raw.startModes)) {
      if (
        isAgentId(id) &&
        harnessOf(id) !== 'fake-agent' &&
        typeof mode === 'string' &&
        mode.length > 0 &&
        mode.length <= 64
      ) {
        modes[id] = mode
      }
    }
    file.startModes = modes
  }
  // Project only plugin-owned marketplace items for trusted internal AgentHost
  // PluginsService reads; never project user/registry/manual/local entries.
  if (isPlainObject(raw.marketplace)) {
    const rawSkills: unknown = raw.marketplace.skills
    const rawMcp: unknown = raw.marketplace.mcp
    file.marketplace = {
      skills: Array.isArray(rawSkills)
        ? rawSkills
            .filter(
              (item): item is MarketSkill =>
                isPlainObject(item) &&
                item.source === 'plugin' &&
                typeof item.id === 'string' &&
                pluginItem(item.id) !== null,
            )
            .map((item) => structuredClone(item))
        : [],
      mcp: Array.isArray(rawMcp)
        ? rawMcp
            .filter(
              (item): item is MarketServer =>
                isPlainObject(item) &&
                item.source === 'plugin' &&
                typeof item.id === 'string' &&
                pluginItem(item.id) !== null,
            )
            .map((item) => structuredClone(item))
        : [],
    }
  }
  return { file, desktop: true, facts: {} }
}

type SanitizedPatchResult =
  | { ok: true; patch: Record<string, Record<string, unknown>> }
  | { ok: false; error: 'invalid_settings_patch' | 'settings_change_unsupported' }

function sanitizeSettingsCallPatch(patch: unknown): SanitizedPatchResult {
  if (!isPlainObject(patch)) return { ok: false, error: 'invalid_settings_patch' }
  const sections = Object.keys(patch)
  if (sections.length === 0) return { ok: false, error: 'invalid_settings_patch' }

  const sanitized: Record<string, Record<string, unknown>> = {}
  for (const section of sections) {
    if (!Object.hasOwn(CHANGEABLE_FIELDS, section)) {
      return { ok: false, error: 'settings_change_unsupported' }
    }
    const rawGroup = patch[section]
    if (!isPlainObject(rawGroup)) return { ok: false, error: 'invalid_settings_patch' }
    const keys = Object.keys(rawGroup)
    if (keys.length === 0) return { ok: false, error: 'invalid_settings_patch' }

    const allowed: readonly string[] = CHANGEABLE_FIELDS[section as ChangeableSection]
    const cleanGroup: Record<string, unknown> = {}
    for (const key of keys) {
      if (!allowed.includes(key)) {
        return { ok: false, error: 'settings_change_unsupported' }
      }
      const value = rawGroup[key]
      if (value === undefined) return { ok: false, error: 'invalid_settings_patch' }
      if (
        section === 'general' &&
        key === 'defaultAgent' &&
        value !== null &&
        (!isAgentId(value) || harnessOf(value) === 'fake-agent')
      ) {
        return { ok: false, error: 'settings_change_unsupported' }
      }
      try {
        cleanGroup[key] = structuredClone(value)
      } catch {
        return { ok: false, error: 'invalid_settings_patch' }
      }
    }
    sanitized[section] = cleanGroup
  }
  return { ok: true, patch: sanitized }
}

type SanitizedPluginEditResult =
  | { ok: true; edit: Record<string, unknown> }
  | {
      ok: false
      error: 'invalid_settings_patch' | 'settings_change_unsupported' | 'settings_plugins_forbidden'
    }

function sanitizePluginListEdit(
  raw: unknown,
):
  | { ok: true; edit: Record<string, unknown> }
  | { ok: false; error: 'invalid_settings_patch' | 'settings_change_unsupported' } {
  if (!isPlainObject(raw)) return { ok: false, error: 'invalid_settings_patch' }
  const keys = Object.keys(raw)
  if (keys.length === 0) return { ok: false, error: 'invalid_settings_patch' }
  for (const key of keys) {
    if (key !== 'put' && key !== 'remove') {
      return { ok: false, error: 'settings_change_unsupported' }
    }
  }
  const clean: Record<string, unknown> = {}
  if (Object.hasOwn(raw, 'put')) {
    if (!Array.isArray(raw.put)) return { ok: false, error: 'invalid_settings_patch' }
    for (const item of raw.put) {
      if (!isPlainObject(item)) return { ok: false, error: 'invalid_settings_patch' }
      if (item.source !== 'plugin' || typeof item.id !== 'string' || pluginItem(item.id) === null) {
        return { ok: false, error: 'settings_change_unsupported' }
      }
    }
    try {
      clean.put = structuredClone(raw.put)
    } catch {
      return { ok: false, error: 'invalid_settings_patch' }
    }
  }
  if (Object.hasOwn(raw, 'remove')) {
    if (!Array.isArray(raw.remove)) return { ok: false, error: 'invalid_settings_patch' }
    for (const id of raw.remove) {
      if (typeof id !== 'string') return { ok: false, error: 'invalid_settings_patch' }
      if (pluginItem(id) === null) return { ok: false, error: 'settings_change_unsupported' }
    }
    clean.remove = [...(raw.remove as string[])]
  }
  return { ok: true, edit: clean }
}

// Accepts ONLY the narrow PluginsService.editSettings payload:
// `{ marketplace: { skillsEdit?, mcpEdit? } }`. Rejects any other section,
// whole-list replacement, disabledBuiltinSkills, or non-plugin items.
function sanitizePluginSettingsCallPatch(patch: unknown): SanitizedPluginEditResult {
  if (!isPlainObject(patch)) return { ok: false, error: 'invalid_settings_patch' }
  const sections = Object.keys(patch)
  if (sections.length === 0) return { ok: false, error: 'invalid_settings_patch' }
  if (sections.length !== 1 || sections[0] !== 'marketplace') {
    return { ok: false, error: 'settings_plugins_forbidden' }
  }
  const marketplace = patch.marketplace
  if (!isPlainObject(marketplace)) return { ok: false, error: 'invalid_settings_patch' }
  const keys = Object.keys(marketplace)
  if (keys.length === 0) return { ok: false, error: 'invalid_settings_patch' }
  const clean: Record<string, unknown> = {}
  for (const key of keys) {
    if (key !== 'skillsEdit' && key !== 'mcpEdit') {
      return { ok: false, error: 'settings_change_unsupported' }
    }
    const checked = sanitizePluginListEdit(marketplace[key])
    if (!checked.ok) return checked
    clean[key] = checked.edit
  }
  return { ok: true, edit: clean }
}

function mapSettingsError(error: unknown): string {
  if (error instanceof PreviewError) {
    switch (error.code) {
      case 'operation_restricted':
        return 'settings_unavailable'
      case 'invalid_request':
        return 'invalid_settings_patch'
      case 'unexpected_field':
        return 'settings_change_unsupported'
      default:
        return 'settings_update_failed'
    }
  }
  return 'settings_update_failed'
}

// Standalone / unbound / demo fallback: always explicitly refuse every desktop call.
export function answerUnboundDesktopCall(host: DesktopCallHost, message: HostToMain): void {
  switch (message.type) {
    case 'host:browser-call':
      if (!Number.isSafeInteger(message.callId)) return
      host.browserResult(message.callId, undefined, {
        code: 'unavailable',
        message: BROWSER_UNAVAILABLE,
      })
      break
    case 'host:open-browser':
      if (!Number.isSafeInteger(message.callId)) return
      host.openBrowserResult(message.callId, false)
      break
    case 'host:settings-call':
      if (!Number.isSafeInteger(message.callId)) return
      host.settingsResult(message.callId, { error: 'settings_unavailable' })
      break
    case 'host:theme-call':
      if (!Number.isSafeInteger(message.callId)) return
      host.themeResult(message.callId, { error: 'themes_unavailable' })
      break
  }
}

// Live-only internal desktop call handler bound by startLiveService for a real
// locked profile. Guarantees every handled callId settles at most and at least
// once across async writes, errors, and shutdown/disconnect.
export class LiveDesktopCalls {
  private closed = false
  private queue: Promise<void> = Promise.resolve()
  private readonly pending = new Map<string, () => void>()
  private readonly inFlight = new Set<Promise<void>>()
  private seq = 0

  constructor(private readonly settings: LiveSettingsBridge) {}

  handle(host: DesktopCallHost, message: HostToMain): void {
    switch (message.type) {
      case 'host:browser-call':
        if (!Number.isSafeInteger(message.callId)) return
        try {
          host.browserResult(message.callId, undefined, {
            code: 'unavailable',
            message: BROWSER_UNAVAILABLE,
          })
        } catch {
          // Ignore disconnected host errors.
        }
        break
      case 'host:open-browser':
        if (!Number.isSafeInteger(message.callId)) return
        try {
          host.openBrowserResult(message.callId, false)
        } catch {
          // Ignore disconnected host errors.
        }
        break
      case 'host:settings-call':
        if (!Number.isSafeInteger(message.callId)) return
        this.handleSettingsCall(host, message.callId, message.call)
        break
      case 'host:theme-call':
        if (!Number.isSafeInteger(message.callId)) return
        this.handleThemeCall(host, message.callId, message.call)
        break
    }
  }

  private createSettingsSettler(
    host: DesktopCallHost,
    callId: number,
  ): (answer: SettingsCallAnswer) => void {
    const key = `settings:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: SettingsCallAnswer): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      try {
        host.settingsResult(callId, answer)
      } catch {
        // Ignore disconnected host errors.
      }
    }
    this.pending.set(key, () => settle({ error: 'settings_unavailable' }))
    return settle
  }

  private createThemeSettler(
    host: DesktopCallHost,
    callId: number,
  ): (answer: ThemeCallAnswer) => void {
    const key = `theme:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: ThemeCallAnswer): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      try {
        host.themeResult(callId, answer)
      } catch {
        // Ignore disconnected host errors.
      }
    }
    this.pending.set(key, () => settle({ error: 'themes_unavailable' }))
    return settle
  }

  private enqueue(work: () => Promise<void>): void {
    const task = this.queue
      .then(work)
      .catch(() => {
        // Call-level errors are caught inside work and converted to safe replies.
      })
      .finally(() => {
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
    this.queue = task
  }

  private async readTrustedSnapshot(): Promise<SettingsSnapshot> {
    const raw = this.settings.readTrustedSnapshot
      ? await this.settings.readTrustedSnapshot()
      : this.settings.trustedSnapshot
        ? this.settings.trustedSnapshot()
        : this.settings.snapshot()
    return safeSettingsSnapshot(raw)
  }

  private handleSettingsCall(host: DesktopCallHost, callId: number, call: unknown): void {
    const settle = this.createSettingsSettler(host, callId)
    if (this.closed) {
      settle({ error: 'settings_unavailable' })
      return
    }
    if (!isPlainObject(call)) {
      settle({ error: 'invalid_settings_call' })
      return
    }
    if (call.kind === 'read') {
      if (Object.keys(call).length !== 1) {
        settle({ error: 'invalid_settings_call' })
        return
      }
      this.enqueue(async () => {
        if (this.closed) {
          settle({ error: 'settings_unavailable' })
          return
        }
        try {
          const snapshot = await this.readTrustedSnapshot()
          if (this.closed) {
            settle({ error: 'settings_unavailable' })
            return
          }
          settle({ result: snapshot })
        } catch {
          settle({ error: 'settings_unavailable' })
        }
      })
      return
    }
    if (call.kind === 'change') {
      if (Object.hasOwn(call, 'plugins')) {
        if (call.plugins !== true) {
          settle({ error: 'settings_plugins_forbidden' })
          return
        }
        if (Object.keys(call).length !== 3 || !Object.hasOwn(call, 'patch')) {
          settle({ error: 'invalid_settings_call' })
          return
        }
        const checked = sanitizePluginSettingsCallPatch(call.patch)
        if (!checked.ok) {
          settle({ error: checked.error })
          return
        }
        const applyPluginEdit = this.settings.applyPluginMarketplaceEdit?.bind(this.settings)
        if (!applyPluginEdit) {
          settle({ error: 'settings_unavailable' })
          return
        }
        const edit = checked.edit
        this.enqueue(async () => {
          if (this.closed) {
            settle({ error: 'settings_unavailable' })
            return
          }
          try {
            await applyPluginEdit(edit)
            if (this.closed) {
              settle({ error: 'settings_unavailable' })
              return
            }
            const snapshot = await this.readTrustedSnapshot()
            if (this.closed) {
              settle({ error: 'settings_unavailable' })
              return
            }
            settle({ result: snapshot })
          } catch (error) {
            settle({ error: mapSettingsError(error) })
          }
        })
        return
      }
      if (Object.keys(call).length !== 2 || !Object.hasOwn(call, 'patch')) {
        settle({ error: 'invalid_settings_call' })
        return
      }
      const checked = sanitizeSettingsCallPatch(call.patch)
      if (!checked.ok) {
        settle({ error: checked.error })
        return
      }
      const patch = checked.patch
      this.enqueue(async () => {
        if (this.closed) {
          settle({ error: 'settings_unavailable' })
          return
        }
        try {
          if (this.settings.applyExternalPatch) {
            await this.settings.applyExternalPatch(patch)
          } else {
            await this.settings.handle(0, 1, { action: 'patch', patch })
          }
          if (this.closed) {
            settle({ error: 'settings_unavailable' })
            return
          }
          const snapshot = await this.readTrustedSnapshot()
          if (this.closed) {
            settle({ error: 'settings_unavailable' })
            return
          }
          settle({ result: snapshot })
        } catch (error) {
          settle({ error: mapSettingsError(error) })
        }
      })
      return
    }
    settle({ error: 'invalid_settings_call' })
  }

  private handleThemeCall(host: DesktopCallHost, callId: number, call: unknown): void {
    const settle = this.createThemeSettler(host, callId)
    if (this.closed) {
      settle({ error: 'themes_unavailable' })
      return
    }
    // GPUI desktop only ships the built-in Kettu theme and has no custom
    // ThemeStore or appearance.colorTheme selector. Serve read-only list safely
    // and refuse all installs, removals and local disk path lookups.
    if (isPlainObject(call) && call.kind === 'list' && Object.keys(call).length === 1) {
      settle({
        result: {
          kind: 'list',
          chosen: BUILTIN_THEME_ID,
          themes: [
            {
              id: BUILTIN_THEME_ID,
              name: 'Kettu',
              active: true,
              source: 'builtin',
            },
          ],
        },
      })
      return
    }
    settle({ error: 'themes_unavailable' })
  }

  async close(): Promise<void> {
    this.closed = true
    for (const abort of [...this.pending.values()]) abort()
    this.pending.clear()
    await Promise.allSettled([...this.inFlight])
  }
}
