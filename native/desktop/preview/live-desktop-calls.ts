// Internal AgentHost <-> live-service desktop call boundary for GPUI.
// Keep agent settings and theme calls inside the host. UI events use separate projections.
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { BROWSER_UNAVAILABLE, type BrowserCallAnswer } from '@shared/browser'
import {
  isFileAccessCopiedFile,
  isFileAccessReopenItem,
  type FileAccessStatus,
} from '@shared/file-access'
import type {
  HostToMain,
  SettingsCallAnswer,
  SettingsSnapshot,
  ThemeCallAnswer,
} from '@shared/host-control'
import { validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { pluginItem } from '@shared/plugins'
import { DEFAULT_SETTINGS, type SettingsFile } from '@shared/settings'
import { BUILTIN_THEME_ID } from '@shared/themes'
import type { AgentHost } from '../../../src/agent-host/host'
import { isLoopbackHost, readOsSystemProxy } from '../../../src/agent-host/proxy-resolve'
import {
  DEFAULT_REVEAL_TIMEOUT_MS,
  DEFAULT_TRASH_TIMEOUT_MS,
  INVALID_TRASH_PATHS,
  MAX_TRASH_PATHS,
  TRASH_FAILED,
  TRASH_TIMED_OUT,
  TRASH_UNAVAILABLE,
  revealLocalPath,
  trashLocalPaths,
  validateLocalActionPath,
} from './live-file-actions'
import type { DecisionRenderPngAnswer, DecisionRenderTarget } from './live-genui-render'
import type { ExternalBrowserCallHandler } from './live-browser-external'
import {
  sanitizeFileAccessError,
  type LiveFileAccessHandlers,
  type PickAndCopyResult,
} from './live-file-access'
import { desktopFields as READABLE_FIELDS } from './live-settings-fields'
import { PreviewError } from './protocol'

export type DesktopCallHost = Pick<
  AgentHost,
  'browserResult' | 'openBrowserResult' | 'settingsResult' | 'themeResult'
> &
  Partial<
    Pick<
      AgentHost,
      | 'deviceResult'
      | 'terminalResult'
      | 'pluginRemoteResult'
      | 'decisionRenderResult'
      | 'trashResult'
      | 'revealPathResult'
      | 'fileAccessProbeResult'
      | 'fileAccessPickCopyResult'
      | 'fileAccessCopyProtectedResult'
      | 'fileAccessReopenResult'
      | 'proxyResult'
      | 'mcpInstallResult'
    >
  >

export interface LiveDesktopCallsOptions {
  resolveSystemProxy?: (url: string) => Promise<string | null>
  trashPaths?: (paths: readonly string[], signal: AbortSignal) => Promise<string | null>
  revealPath?: (target: string, isDirectory: boolean, signal: AbortSignal) => Promise<boolean>
  renderDecision?: (
    callId: number,
    target: DecisionRenderTarget,
  ) => Promise<DecisionRenderPngAnswer | null>
  browser?: ExternalBrowserCallHandler
  fileAccess?: LiveFileAccessHandlers
  fileAccessProbeTimeoutMs?: number
  fileAccessCopyTimeoutMs?: number
  fileAccessReopenTimeoutMs?: number
  trashTimeoutMs?: number
  revealTimeoutMs?: number
}

const DEVICE_UNAVAILABLE = 'Device tools are unavailable in this desktop build.'
const TERMINAL_UNAVAILABLE = 'Agent terminal tools are unavailable in this desktop build.'
const PLUGIN_REMOTE_UNAVAILABLE = 'Plugin remote data calls are unavailable in this desktop build.'
const FILE_ACCESS_UNAVAILABLE =
  'Protected file access controls are unavailable in this desktop build.'
const DEFAULT_FILE_ACCESS_PROBE_TIMEOUT_MS = 4_000
const DEFAULT_FILE_ACCESS_COPY_TIMEOUT_MS = 10_000
const DEFAULT_FILE_ACCESS_REOPEN_TIMEOUT_MS = 10_000
const MAX_FILE_ACCESS_PATH_LENGTH = 4_096
const MAX_FILE_ACCESS_SESSION_LENGTH = 128
const MCP_INSTALL_UNAVAILABLE = 'MCP server import is unavailable in this desktop build.'
const MAX_PROXY_URL_LENGTH = 2048
const MAX_TRASH_ERROR_LENGTH = 240

export interface LiveSettingsBridge {
  themes?: {
    list(): Promise<ThemeCallAnswer>
    answerCall?(call: unknown): Promise<ThemeCallAnswer>
  }
  snapshot(): SettingsFile
  trustedSnapshot?(): SettingsFile
  readTrustedSnapshot?(): Promise<SettingsFile>
  handle(id: number, token: number, data: unknown): Promise<unknown>
  applyAgentPatch?(patch: unknown): Promise<void>
  applyExternalPatch?(patch: unknown): Promise<unknown>
  applyPluginMarketplaceEdit?(edit: unknown): Promise<void>
  applyHostMarketplaceEdit?(edit: unknown, copies: boolean): Promise<void>
  addAgent?(harnessId: unknown, name: unknown, configDir: unknown): Promise<AgentId>
}

type ReadableSection = keyof typeof READABLE_FIELDS

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function safeSettingsSnapshot(raw: SettingsFile, trusted: boolean): SettingsSnapshot {
  if (!isPlainObject(raw)) throw new Error('invalid_snapshot')
  if (trusted) return { file: structuredClone(raw), desktop: true, facts: {} }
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
  return { file, desktop: true, facts: {} }
}

// The settings catalog can update host preferences missing from the GPUI payload.
// Use the owner's validated schema for values, including host-specific lists.
function checkAgentPatch(
  raw: unknown,
): { ok: true; patch: Record<string, unknown> } | { ok: false; error: string } {
  if (!isPlainObject(raw) || !Object.keys(raw).length)
    return { ok: false, error: 'invalid_settings_patch' }
  for (const [key, value] of Object.entries(raw)) {
    if (
      !Object.hasOwn(READABLE_FIELDS, key) &&
      ![
        'agents',
        'agentOrder',
        'disabledAgents',
        'startModes',
        'agentProxies',
        'proxy',
        'mcp',
        'remote',
        'computerUse',
      ].includes(key)
    ) {
      return { ok: false, error: 'settings_change_unsupported' }
    }
    if (
      isPlainObject(value) &&
      !Object.keys(value).length &&
      !['startModes', 'agentProxies', 'agents'].includes(key)
    )
      return { ok: false, error: 'invalid_settings_patch' }
    if (
      key === 'general' &&
      isPlainObject(value) &&
      value.defaultAgent != null &&
      (!isAgentId(value.defaultAgent) || harnessOf(value.defaultAgent) === 'fake-agent')
    )
      return { ok: false, error: 'settings_change_unsupported' }
  }
  try {
    const patch = structuredClone(raw)
    validateSettingsPatch(patch)
    return { ok: true, patch }
  } catch {
    return { ok: false, error: 'invalid_settings_patch' }
  }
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

function callSafely(fn: () => void): void {
  try {
    fn()
  } catch {
    // Ignore disconnected host errors.
  }
}

function hasControlChar(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x1f || code === 0x7f) return true
  }
  return false
}

function sanitizeProxyTargetUrl(raw: unknown): string | null {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > MAX_PROXY_URL_LENGTH) {
    return null
  }
  if (hasControlChar(raw)) return null
  const parsed = URL.parse(raw)
  if (!parsed || (parsed.protocol !== 'http:' && parsed.protocol !== 'https:')) return null
  if (!parsed.hostname || isLoopbackHost(parsed.hostname)) return null
  // Strip userinfo, path, query and fragment so URL credentials and query
  // parameters never cross into OS proxy queries or downstream callbacks.
  return `${parsed.protocol}//${parsed.host}/`
}

function sanitizeProxyAnswer(raw: unknown): string | null {
  if (typeof raw !== 'string' || raw.length === 0 || raw.length > MAX_PROXY_URL_LENGTH) {
    return null
  }
  if (hasControlChar(raw)) return null
  return raw
}

function normalizeTimeoutMs(value: number | undefined, fallback: number): number {
  if (typeof value === 'number' && Number.isFinite(value) && value > 0) {
    return Math.min(Math.floor(value), 120_000)
  }
  return fallback
}

function sanitizeTrashError(raw: unknown): string {
  if (typeof raw !== 'string') return TRASH_FAILED
  if (hasControlChar(raw)) return TRASH_FAILED
  const trimmed = raw.trim()
  if (trimmed.length === 0 || trimmed.length > MAX_TRASH_ERROR_LENGTH) return TRASH_FAILED
  return trimmed
}

function validateTrashPathsInput(raw: unknown): string[] | null {
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_TRASH_PATHS) return null
  const validated: string[] = []
  for (const item of raw) {
    const checked = validateLocalActionPath(item)
    if (!checked) return null
    validated.push(checked)
  }
  return validated
}

// Synchronous exact-once refusals for capabilities unavailable in GPUI desktop,
// shared between unbound/standalone and live paths so agents never wait for timeouts.
function answerUnsupportedDesktopCall(host: DesktopCallHost, message: HostToMain): boolean {
  switch (message.type) {
    case 'host:browser-call':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() =>
          host.browserResult(message.callId, undefined, {
            code: 'unavailable',
            message: BROWSER_UNAVAILABLE,
          }),
        )
      }
      return true
    case 'host:open-browser':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() => host.openBrowserResult(message.callId, false))
      }
      return true
    case 'host:device-call':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() =>
          host.deviceResult?.(message.callId, {
            error: { code: 'unavailable', message: DEVICE_UNAVAILABLE },
          }),
        )
      }
      return true
    case 'host:terminal-call':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() =>
          host.terminalResult?.(message.callId, {
            error: { code: 'unavailable', message: TERMINAL_UNAVAILABLE },
          }),
        )
      }
      return true
    case 'host:plugin-remote-call':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() =>
          host.pluginRemoteResult?.(message.callId, {
            ok: false,
            code: 'unavailable',
            message: PLUGIN_REMOTE_UNAVAILABLE,
          }),
        )
      }
      return true
    case 'host:decision-render':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() => host.decisionRenderResult?.(message.callId, null))
      }
      return true
    case 'host:file-access-probe':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() => host.fileAccessProbeResult?.(message.callId, 'unknown'))
      }
      return true
    case 'host:file-access-pick-copy':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() =>
          host.fileAccessPickCopyResult?.(message.callId, { error: FILE_ACCESS_UNAVAILABLE }),
        )
      }
      return true
    case 'host:file-access-copy-protected':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() =>
          host.fileAccessCopyProtectedResult?.(message.callId, null, FILE_ACCESS_UNAVAILABLE),
        )
      }
      return true
    case 'host:file-access-reopen':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() =>
          host.fileAccessReopenResult?.(message.callId, false, FILE_ACCESS_UNAVAILABLE),
        )
      }
      return true
    case 'host:mcp-install':
      if (Number.isSafeInteger(message.callId)) {
        callSafely(() => host.mcpInstallResult?.(message.callId, MCP_INSTALL_UNAVAILABLE))
      }
      return true
    default:
      return false
  }
}

// Standalone / unbound / demo fallback: always explicitly refuse every desktop call.
export function answerUnboundDesktopCall(host: DesktopCallHost, message: HostToMain): void {
  if (answerUnsupportedDesktopCall(host, message)) return
  switch (message.type) {
    case 'host:settings-call':
      if (!Number.isSafeInteger(message.callId)) return
      callSafely(() => host.settingsResult(message.callId, { error: 'settings_unavailable' }))
      break
    case 'host:theme-call':
      if (!Number.isSafeInteger(message.callId)) return
      callSafely(() => host.themeResult(message.callId, { error: 'themes_unavailable' }))
      break
    case 'host:resolve-proxy':
      if (!Number.isSafeInteger(message.callId)) return
      callSafely(() => host.proxyResult?.(message.callId, null))
      break
    case 'host:trash-call':
      if (!Number.isSafeInteger(message.callId)) return
      callSafely(() => host.trashResult?.(message.callId, TRASH_UNAVAILABLE))
      break
    case 'host:reveal-path':
      if (!Number.isSafeInteger(message.callId)) return
      callSafely(() => host.revealPathResult?.(message.callId, false))
      break
  }
}

// Live-only internal desktop call handler bound by startLiveService for a real
// locked profile. Guarantees every handled callId settles at most and at least
// once across async writes, errors, and shutdown/disconnect.
export class LiveDesktopCalls {
  private closed = false
  private queue: Promise<void> = Promise.resolve()
  private readonly shutdown = new AbortController()
  private readonly pending = new Map<string, () => void>()
  private readonly inFlight = new Set<Promise<void>>()
  private readonly resolveSystemProxy: (url: string) => Promise<string | null>
  private readonly trashPaths: (
    paths: readonly string[],
    signal: AbortSignal,
  ) => Promise<string | null>
  private readonly revealPath: (
    target: string,
    isDirectory: boolean,
    signal: AbortSignal,
  ) => Promise<boolean>
  private readonly renderDecision?: (
    callId: number,
    target: DecisionRenderTarget,
  ) => Promise<DecisionRenderPngAnswer | null>
  private readonly browser?: ExternalBrowserCallHandler
  private readonly fileAccess?: LiveFileAccessHandlers
  private readonly fileAccessProbeTimeoutMs: number
  private readonly fileAccessCopyTimeoutMs: number
  private readonly fileAccessReopenTimeoutMs: number
  private readonly trashTimeoutMs: number
  private readonly revealTimeoutMs: number
  private seq = 0

  constructor(
    private readonly settings: LiveSettingsBridge,
    options: LiveDesktopCallsOptions = {},
  ) {
    this.resolveSystemProxy = options.resolveSystemProxy ?? ((url) => readOsSystemProxy(url))
    this.trashTimeoutMs = normalizeTimeoutMs(options.trashTimeoutMs, DEFAULT_TRASH_TIMEOUT_MS)
    this.revealTimeoutMs = normalizeTimeoutMs(options.revealTimeoutMs, DEFAULT_REVEAL_TIMEOUT_MS)
    this.fileAccessProbeTimeoutMs = normalizeTimeoutMs(
      options.fileAccessProbeTimeoutMs,
      DEFAULT_FILE_ACCESS_PROBE_TIMEOUT_MS,
    )
    this.fileAccessCopyTimeoutMs = normalizeTimeoutMs(
      options.fileAccessCopyTimeoutMs,
      DEFAULT_FILE_ACCESS_COPY_TIMEOUT_MS,
    )
    this.fileAccessReopenTimeoutMs = normalizeTimeoutMs(
      options.fileAccessReopenTimeoutMs,
      DEFAULT_FILE_ACCESS_REOPEN_TIMEOUT_MS,
    )
    this.trashPaths =
      options.trashPaths ??
      ((paths, signal) => trashLocalPaths(paths, { signal, timeoutMs: this.trashTimeoutMs }))
    this.revealPath =
      options.revealPath ??
      ((target, isDirectory, signal) =>
        revealLocalPath(target, isDirectory, { signal, timeoutMs: this.revealTimeoutMs }))
    this.renderDecision = options.renderDecision
    this.browser = options.browser
    this.fileAccess = options.fileAccess
  }

  handle(host: DesktopCallHost, message: HostToMain): void {
    if (message.type === 'host:decision-render' && this.renderDecision) {
      if (!Number.isSafeInteger(message.callId)) return
      this.handleDecisionRender(host, message.callId, message.target)
      return
    }
    if (this.browser) {
      switch (message.type) {
        case 'host:browser-call':
          if (!Number.isSafeInteger(message.callId)) return
          this.handleBrowserCall(host, message)
          return
        case 'host:browser-origin-decide':
          this.browser.handleOriginDecide(message)
          return
        case 'host:browser-turn-ended':
          this.browser.handleTurnEnded(message.sessionId)
          return
        case 'host:browser-ask-answer':
          this.browser.handleAskAnswer(message.sessionId, message.outcome)
          return
      }
    }
    if (this.fileAccess) {
      switch (message.type) {
        case 'host:file-access-probe':
          if (!Number.isSafeInteger(message.callId)) return
          this.handleFileAccessProbe(host, message.callId)
          return
        case 'host:file-access-pick-copy':
          if (!Number.isSafeInteger(message.callId)) return
          this.handleFileAccessPickCopy(
            host,
            message.callId,
            message.sessionId,
            message.defaultPath,
          )
          return
        case 'host:file-access-copy-protected':
          if (!Number.isSafeInteger(message.callId)) return
          this.handleFileAccessCopyProtected(
            host,
            message.callId,
            message.sourcePath,
            message.destDir,
          )
          return
        case 'host:file-access-reopen':
          if (!Number.isSafeInteger(message.callId)) return
          this.handleFileAccessReopen(host, message.callId, message)
          return
      }
    }
    if (answerUnsupportedDesktopCall(host, message)) return
    switch (message.type) {
      case 'host:settings-call':
        if (!Number.isSafeInteger(message.callId)) return
        this.handleSettingsCall(host, message.callId, message.call)
        break
      case 'host:theme-call':
        if (!Number.isSafeInteger(message.callId)) return
        this.handleThemeCall(host, message.callId, message.call)
        break
      case 'host:resolve-proxy':
        if (!Number.isSafeInteger(message.callId)) return
        this.handleResolveProxy(host, message.callId, message.url)
        break
      case 'host:trash-call':
        if (!Number.isSafeInteger(message.callId)) return
        this.handleTrashCall(host, message.callId, message.paths)
        break
      case 'host:reveal-path':
        if (!Number.isSafeInteger(message.callId)) return
        this.handleRevealPath(host, message.callId, message.path, message.isDirectory)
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

  private createProxySettler(
    host: DesktopCallHost,
    callId: number,
  ): (proxy: string | null) => void {
    const key = `proxy:${callId}:${++this.seq}`
    let settled = false
    const settle = (proxy: string | null): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => host.proxyResult?.(callId, proxy))
    }
    this.pending.set(key, () => settle(null))
    return settle
  }

  private createTrashSettler(
    host: DesktopCallHost,
    callId: number,
  ): (error: string | null) => void {
    const key = `trash:${callId}:${++this.seq}`
    let settled = false
    const settle = (error: string | null): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => host.trashResult?.(callId, error))
    }
    this.pending.set(key, () => settle(TRASH_UNAVAILABLE))
    return settle
  }

  private createRevealPathSettler(host: DesktopCallHost, callId: number): (ok: boolean) => void {
    const key = `reveal:${callId}:${++this.seq}`
    let settled = false
    const settle = (ok: boolean): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => host.revealPathResult?.(callId, ok))
    }
    this.pending.set(key, () => settle(false))
    return settle
  }

  private createBrowserSettler(
    host: DesktopCallHost,
    callId: number,
  ): (answer: BrowserCallAnswer) => void {
    const key = `browser:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: BrowserCallAnswer): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => {
        if ('error' in answer) host.browserResult(callId, undefined, answer.error)
        else host.browserResult(callId, answer.result, undefined)
      })
    }
    this.pending.set(key, () =>
      settle({ error: { code: 'unavailable', message: BROWSER_UNAVAILABLE } }),
    )
    return settle
  }

  private handleBrowserCall(
    host: DesktopCallHost,
    message: Extract<HostToMain, { type: 'host:browser-call' }>,
  ): void {
    const settle = this.createBrowserSettler(host, message.callId)
    const browser = this.browser
    if (this.closed || !browser || this.shutdown.signal.aborted) {
      settle({ error: { code: 'unavailable', message: BROWSER_UNAVAILABLE } })
      return
    }
    const task = Promise.resolve()
      .then(() => browser.handleCall(message))
      .then(
        (answer) => {
          if (this.closed) {
            settle({ error: { code: 'unavailable', message: BROWSER_UNAVAILABLE } })
            return
          }
          settle(answer)
        },
        (error) => {
          settle({
            error: {
              code: 'unavailable',
              message:
                error instanceof Error && error.message.trim()
                  ? error.message
                  : BROWSER_UNAVAILABLE,
            },
          })
        },
      )
      .finally(() => {
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private createDecisionRenderSettler(
    host: DesktopCallHost,
    callId: number,
  ): (answer: DecisionRenderPngAnswer | null) => void {
    const key = `decision-render:${callId}:${++this.seq}`
    let settled = false
    const settle = (answer: DecisionRenderPngAnswer | null): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => {
        if (answer) {
          host.decisionRenderResult?.(callId, answer.pngBase64, answer.width, answer.height)
        } else {
          host.decisionRenderResult?.(callId, null)
        }
      })
    }
    this.pending.set(key, () => settle(null))
    return settle
  }

  private createFileAccessProbeSettler(
    host: DesktopCallHost,
    callId: number,
  ): (status: FileAccessStatus) => void {
    const key = `file-access-probe:${callId}:${++this.seq}`
    let settled = false
    const settle = (status: FileAccessStatus): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => host.fileAccessProbeResult?.(callId, status))
    }
    this.pending.set(key, () => settle('unknown'))
    return settle
  }

  private createFileAccessPickCopySettler(
    host: DesktopCallHost,
    callId: number,
  ): (res: PickAndCopyResult) => void {
    const key = `file-access-pick:${callId}:${++this.seq}`
    let settled = false
    const settle = (res: PickAndCopyResult): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => host.fileAccessPickCopyResult?.(callId, res))
    }
    this.pending.set(key, () => settle({ error: FILE_ACCESS_UNAVAILABLE }))
    return settle
  }

  private createFileAccessCopyProtectedSettler(
    host: DesktopCallHost,
    callId: number,
  ): (copiedPath: string | null, error?: string) => void {
    const key = `file-access-copy:${callId}:${++this.seq}`
    let settled = false
    const settle = (copiedPath: string | null, error?: string): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => host.fileAccessCopyProtectedResult?.(callId, copiedPath, error))
    }
    this.pending.set(key, () => settle(null, FILE_ACCESS_UNAVAILABLE))
    return settle
  }

  private createFileAccessReopenSettler(
    host: DesktopCallHost,
    callId: number,
  ): (ok: boolean, error?: string) => void {
    const key = `file-access-reopen:${callId}:${++this.seq}`
    let settled = false
    const settle = (ok: boolean, error?: string): void => {
      if (settled) return
      settled = true
      this.pending.delete(key)
      callSafely(() => host.fileAccessReopenResult?.(callId, ok, error))
    }
    this.pending.set(key, () => settle(false, FILE_ACCESS_UNAVAILABLE))
    return settle
  }

  private handleFileAccessProbe(host: DesktopCallHost, callId: number): void {
    const settle = this.createFileAccessProbeSettler(host, callId)
    const fileAccess = this.fileAccess
    if (this.closed || !fileAccess || this.shutdown.signal.aborted) {
      settle('unknown')
      return
    }
    const timer = setTimeout(() => {
      settle('unknown')
    }, this.fileAccessProbeTimeoutMs)
    timer.unref?.()
    const task = Promise.resolve()
      .then(() => fileAccess.probe())
      .then(
        (status) => {
          if (this.closed) return settle('unknown')
          settle(status === 'granted' || status === 'denied' ? status : 'unknown')
        },
        () => settle('unknown'),
      )
      .finally(() => {
        clearTimeout(timer)
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private handleFileAccessPickCopy(
    host: DesktopCallHost,
    callId: number,
    rawSessionId: unknown,
    rawDefaultPath: unknown,
  ): void {
    const settle = this.createFileAccessPickCopySettler(host, callId)
    const fileAccess = this.fileAccess
    if (this.closed || !fileAccess || this.shutdown.signal.aborted) {
      settle({ error: FILE_ACCESS_UNAVAILABLE })
      return
    }
    if (
      typeof rawSessionId !== 'string' ||
      rawSessionId.length === 0 ||
      rawSessionId.length > MAX_FILE_ACCESS_SESSION_LENGTH ||
      hasControlChar(rawSessionId) ||
      typeof rawDefaultPath !== 'string' ||
      rawDefaultPath.length > MAX_FILE_ACCESS_PATH_LENGTH ||
      hasControlChar(rawDefaultPath)
    ) {
      settle({ error: 'Invalid file access pick request.' })
      return
    }
    const controller = new AbortController()
    const onShutdown = (): void => controller.abort()
    this.shutdown.signal.addEventListener('abort', onShutdown, { once: true })
    const task = Promise.resolve()
      .then(() =>
        fileAccess.pickAndCopy({
          sessionId: rawSessionId,
          defaultPath: rawDefaultPath,
          signal: controller.signal,
        }),
      )
      .then(
        (res) => {
          if (this.closed) return settle({ error: FILE_ACCESS_UNAVAILABLE })
          if (res && isFileAccessCopiedFile(res.copied)) {
            return settle({ copied: res.copied })
          }
          if (res?.cancelled === true) {
            return settle({ cancelled: true })
          }
          settle({
            error: sanitizeFileAccessError(res?.error, FILE_ACCESS_UNAVAILABLE),
          })
        },
        (error) => {
          if (this.closed) return settle({ error: FILE_ACCESS_UNAVAILABLE })
          settle({ error: sanitizeFileAccessError(error, FILE_ACCESS_UNAVAILABLE) })
        },
      )
      .finally(() => {
        this.shutdown.signal.removeEventListener('abort', onShutdown)
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private handleFileAccessCopyProtected(
    host: DesktopCallHost,
    callId: number,
    rawSourcePath: unknown,
    rawDestDir: unknown,
  ): void {
    const settle = this.createFileAccessCopyProtectedSettler(host, callId)
    const fileAccess = this.fileAccess
    if (this.closed || !fileAccess || this.shutdown.signal.aborted) {
      settle(null, FILE_ACCESS_UNAVAILABLE)
      return
    }
    if (
      typeof rawSourcePath !== 'string' ||
      rawSourcePath.length === 0 ||
      rawSourcePath.length > MAX_FILE_ACCESS_PATH_LENGTH ||
      hasControlChar(rawSourcePath) ||
      typeof rawDestDir !== 'string' ||
      rawDestDir.length === 0 ||
      rawDestDir.length > MAX_FILE_ACCESS_PATH_LENGTH ||
      hasControlChar(rawDestDir)
    ) {
      settle(null, 'Invalid protected attachment copy request.')
      return
    }
    const timer = setTimeout(() => {
      settle(null, 'Timed out copying protected file.')
    }, this.fileAccessCopyTimeoutMs)
    timer.unref?.()
    const task = Promise.resolve()
      .then(() =>
        fileAccess.copyProtected({
          sourcePath: rawSourcePath,
          destDir: rawDestDir,
        }),
      )
      .then(
        (res) => {
          if (this.closed) return settle(null, FILE_ACCESS_UNAVAILABLE)
          if (
            typeof res?.copiedPath === 'string' &&
            res.copiedPath.length > 0 &&
            res.copiedPath.length <= MAX_FILE_ACCESS_PATH_LENGTH &&
            !hasControlChar(res.copiedPath)
          ) {
            return settle(res.copiedPath)
          }
          settle(null, sanitizeFileAccessError(res?.error, 'Could not copy protected file.'))
        },
        (error) => {
          if (this.closed) return settle(null, FILE_ACCESS_UNAVAILABLE)
          settle(null, sanitizeFileAccessError(error, 'Could not copy protected file.'))
        },
      )
      .finally(() => {
        clearTimeout(timer)
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private handleFileAccessReopen(
    host: DesktopCallHost,
    callId: number,
    message: Extract<HostToMain, { type: 'host:file-access-reopen' }>,
  ): void {
    const settle = this.createFileAccessReopenSettler(host, callId)
    const fileAccess = this.fileAccess
    if (this.closed || !fileAccess || this.shutdown.signal.aborted) {
      settle(false, FILE_ACCESS_UNAVAILABLE)
      return
    }
    const item = {
      sessionId: message.sessionId,
      entryId: message.entryId,
      paths: message.paths,
      access: message.access,
      source: message.source,
    }
    if (!isFileAccessReopenItem(item)) {
      settle(false, 'Invalid reopen request.')
      return
    }
    const timer = setTimeout(() => {
      settle(false, 'Timed out waiting to reopen Kettu.')
    }, this.fileAccessReopenTimeoutMs)
    timer.unref?.()
    const task = Promise.resolve()
      .then(() => fileAccess.reopen(item))
      .then(
        (res) => {
          if (this.closed) return settle(false, FILE_ACCESS_UNAVAILABLE)
          if (res?.ok === true) return settle(true)
          settle(false, sanitizeFileAccessError(res?.error, 'Could not reopen Kettu.'))
        },
        (error) => {
          if (this.closed) return settle(false, FILE_ACCESS_UNAVAILABLE)
          settle(false, sanitizeFileAccessError(error, 'Could not reopen Kettu.'))
        },
      )
      .finally(() => {
        clearTimeout(timer)
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private handleDecisionRender(
    host: DesktopCallHost,
    callId: number,
    target: DecisionRenderTarget,
  ): void {
    const settle = this.createDecisionRenderSettler(host, callId)
    const render = this.renderDecision
    if (this.closed || !render || this.shutdown.signal.aborted) {
      settle(null)
      return
    }
    const task = new Promise<DecisionRenderPngAnswer | null>((resolve) => {
      let done = false
      const onAbort = (): void => finish(null)
      const finish = (answer: DecisionRenderPngAnswer | null): void => {
        if (done) return
        done = true
        this.shutdown.signal.removeEventListener('abort', onAbort)
        resolve(answer)
      }
      this.shutdown.signal.addEventListener('abort', onAbort, { once: true })
      Promise.resolve()
        .then(() => render(callId, target))
        .then(
          (answer) => finish(this.closed ? null : (answer ?? null)),
          () => finish(null),
        )
    })
      .then((answer) => {
        settle(answer)
      })
      .finally(() => {
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private handleTrashCall(host: DesktopCallHost, callId: number, rawPaths: unknown): void {
    const settle = this.createTrashSettler(host, callId)
    if (this.closed) {
      settle(TRASH_UNAVAILABLE)
      return
    }
    const paths = validateTrashPathsInput(rawPaths)
    if (!paths) {
      settle(INVALID_TRASH_PATHS)
      return
    }

    const controller = new AbortController()
    const onShutdown = (): void => {
      controller.abort()
    }
    if (this.shutdown.signal.aborted) {
      settle(TRASH_UNAVAILABLE)
      return
    }
    this.shutdown.signal.addEventListener('abort', onShutdown, { once: true })

    const timer = setTimeout(() => {
      controller.abort()
      settle(TRASH_TIMED_OUT)
    }, this.trashTimeoutMs)
    timer.unref?.()

    const task = Promise.resolve()
      .then(() => this.trashPaths(paths, controller.signal))
      .then(
        (error) => {
          if (this.closed) {
            settle(TRASH_UNAVAILABLE)
            return
          }
          if (error === null) {
            settle(null)
            return
          }
          settle(sanitizeTrashError(error))
        },
        () => {
          if (this.closed) {
            settle(TRASH_UNAVAILABLE)
            return
          }
          settle(TRASH_FAILED)
        },
      )
      .finally(() => {
        clearTimeout(timer)
        this.shutdown.signal.removeEventListener('abort', onShutdown)
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private handleRevealPath(
    host: DesktopCallHost,
    callId: number,
    rawPath: unknown,
    rawIsDirectory: unknown,
  ): void {
    const settle = this.createRevealPathSettler(host, callId)
    if (this.closed) {
      settle(false)
      return
    }
    if (typeof rawIsDirectory !== 'boolean') {
      settle(false)
      return
    }
    const target = validateLocalActionPath(rawPath)
    if (!target) {
      settle(false)
      return
    }

    const controller = new AbortController()
    const onShutdown = (): void => {
      controller.abort()
    }
    if (this.shutdown.signal.aborted) {
      settle(false)
      return
    }
    this.shutdown.signal.addEventListener('abort', onShutdown, { once: true })

    const timer = setTimeout(() => {
      controller.abort()
      settle(false)
    }, this.revealTimeoutMs)
    timer.unref?.()

    const task = Promise.resolve()
      .then(() => this.revealPath(target, rawIsDirectory, controller.signal))
      .then(
        (ok) => {
          if (this.closed) {
            settle(false)
            return
          }
          settle(ok === true)
        },
        () => {
          settle(false)
        },
      )
      .finally(() => {
        clearTimeout(timer)
        this.shutdown.signal.removeEventListener('abort', onShutdown)
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
  }

  private handleResolveProxy(host: DesktopCallHost, callId: number, url: unknown): void {
    const settle = this.createProxySettler(host, callId)
    if (this.closed) {
      settle(null)
      return
    }
    const safeUrl = sanitizeProxyTargetUrl(url)
    if (!safeUrl) {
      settle(null)
      return
    }
    const task = Promise.resolve()
      .then(() => this.resolveSystemProxy(safeUrl))
      .then(
        (proxy) => {
          if (this.closed) {
            settle(null)
            return
          }
          settle(sanitizeProxyAnswer(proxy))
        },
        () => {
          settle(null)
        },
      )
      .finally(() => {
        this.inFlight.delete(task)
      })
    this.inFlight.add(task)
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
    return safeSettingsSnapshot(
      raw,
      !!(this.settings.readTrustedSnapshot || this.settings.trustedSnapshot),
    )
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
    if (call.kind === 'addAgent') {
      const { harnessId, name, configDir } = call
      if (
        Object.keys(call).length !== 4 ||
        typeof harnessId !== 'string' ||
        typeof name !== 'string' ||
        typeof configDir !== 'string'
      ) {
        settle({ error: 'invalid_settings_call' })
        return
      }
      const add = this.settings.addAgent?.bind(this.settings)
      if (!add) return settle({ error: 'settings_unavailable' })
      this.enqueue(async () => {
        if (this.closed) return settle({ error: 'settings_unavailable' })
        try {
          const addedAgentId = await add(harnessId, name, configDir)
          const result = await this.readTrustedSnapshot()
          settle(this.closed ? { error: 'settings_unavailable' } : { result, addedAgentId })
        } catch (error) {
          settle({ error: mapSettingsError(error) })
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
      if (isPlainObject(call.patch) && Object.hasOwn(call.patch, 'marketplace')) {
        if (
          Object.keys(call).some((key) => !['kind', 'patch', 'copies'].includes(key)) ||
          (call.copies !== undefined && call.copies !== true) ||
          Object.keys(call.patch).length !== 1 ||
          !isPlainObject(call.patch.marketplace)
        ) {
          settle({ error: 'invalid_settings_call' })
          return
        }
        const apply = this.settings.applyHostMarketplaceEdit?.bind(this.settings)
        const copies = call.copies === true
        const market = call.patch.marketplace
        const keys = Object.keys(market)
        if (
          !apply ||
          keys.length === 0 ||
          keys.some(
            (key) =>
              key !== 'skillsEdit' &&
              (copies || (key !== 'mcpEdit' && key !== 'disabledBuiltinSkills')),
          )
        ) {
          settle({ error: 'settings_change_unsupported' })
          return
        }
        let edit: unknown
        try {
          edit = structuredClone(market)
          validateSettingsPatch({ marketplace: edit })
        } catch {
          settle({ error: 'invalid_settings_patch' })
          return
        }
        this.enqueue(async () => {
          if (this.closed) return settle({ error: 'settings_unavailable' })
          try {
            await apply(edit, copies)
            const snapshot = await this.readTrustedSnapshot()
            settle(this.closed ? { error: 'settings_unavailable' } : { result: snapshot })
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
      const checked = checkAgentPatch(call.patch)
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
          if (this.settings.applyAgentPatch) {
            await this.settings.applyAgentPatch(patch)
          } else if (this.settings.applyExternalPatch) {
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
    if (this.settings.themes?.answerCall) {
      const task = this.settings.themes
        .answerCall(call)
        .then(settle, () => settle({ error: 'themes_unavailable' }))
      this.inFlight.add(task)
      void task.finally(() => this.inFlight.delete(task))
      return
    }
    if (isPlainObject(call) && call.kind === 'list' && Object.keys(call).length === 1) {
      if (this.settings.themes) {
        const task = this.settings.themes
          .list()
          .then(settle, () => settle({ error: 'themes_unavailable' }))
        this.inFlight.add(task)
        void task.finally(() => this.inFlight.delete(task))
        return
      }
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
    this.shutdown.abort()
    for (const abort of [...this.pending.values()]) abort()
    this.pending.clear()
    await Promise.allSettled([...this.inFlight])
  }
}
