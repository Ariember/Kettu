// Controlled configured-MCP server management for MarketService.
// Projects read-only instances, current-session state, and full tool diffs without exposing
// local folder paths, raw URLs, commands, args, env vars, secrets, session IDs, or logs.
// Tool diff acceptance uses a Node-only one-shot handle + host-atomic SHA-256 diff digest check.
import { randomBytes } from 'node:crypto'
import { isAbsolute } from 'node:path'
import type { McpStatus } from '@shared/agent-host'
import {
  resolveCliAgentsSettings,
  type CliAgentsCommand,
  type CliAgentsSettings,
} from '@shared/cli-agents'
import {
  isValidExternalMcpPort,
  resolveExternalMcpSettings,
  type ExternalMcpSettings,
  type ExternalMcpStatus,
} from '@shared/external-mcp'
import type {
  ConnectStart,
  MarketConnection,
  MarketConnections,
  MarketKeyState,
} from '@shared/marketplace'
import type { McpCheck, McpDiscovery } from '@shared/mcp-discovery'
import {
  changedCount,
  type McpInstanceInfo,
  type McpRunState,
  type McpServerInsight,
  type McpToolChanges,
  type McpToolDiff,
  type McpToolGuard,
  type McpToolInfo,
  type SessionMcpServer,
} from '@shared/mcp-insight'
import type { HostSettingsPart } from '@shared/remote/host-admin'
import type { SettingsFile, SettingsPatch } from '@shared/settings'
import {
  canonicalJsonString,
  toolDiffDigest,
} from '../../../src/agent-host/mcp-router/tool-diff-digest'
import { mergeSettings, validateSettingsPatch } from '../../../src/host-services/settings-schema'
import { applyBuiltinEdit, type BuiltinEditStore } from './live-builtin-edits'
import { redactMcpPreviewUrlsInText } from '@shared/mcp-terminal'
import { sanitizeDeviceVerificationLocation } from './live-market-calls'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

const DIFF_HANDLE_RE = /^mcpdiff_[0-9a-f]{32}$/
const REVIEW_TTL_MS = 10 * 60_000
const BROWSER_OAUTH_TTL_MS = 10 * 60_000
const OPEN_OAUTH_TTL_MS = 30_000
const MAX_DEVICE_OAUTH_TTL_MS = 30 * 60_000
const DEVICE_USER_CODE_RE = /^[A-Za-z0-9][A-Za-z0-9._-]{0,31}$/
const MAX_LOGIN_ID_CHARS = 128
const MAX_STAGED_REVIEWS = 32
const MAX_TOOL_NAME_CHARS = 256
const MAX_NOTICE_ID_CHARS = 128
const LOOPBACK_HTTP_URL_RE = /^http:\/\/(?:127\.0\.0\.1|localhost|\[::1\]):\d{1,5}(?:\/[^\s\0]*)?$/i

export type WireMcpRunState =
  'running' | 'idle' | 'starting' | 'needs-sign-in' | 'by-agent' | 'error'

export interface WireMcpInstance {
  sharing: 'session' | 'folder' | 'all' | 'link'
  running: boolean
  forCurrentSession: boolean
  startedAt: number | null
  lastCallAt: number | null
  stopsAt: number | null
}

export interface WireMcpSessionState {
  runState: WireMcpRunState
  instances: number
  tools: number | null
  tokens: number | null
  off: boolean
  routed: boolean
  project: boolean
}

export interface WireMcpToolDiff {
  name: string
  kind: 'added' | 'changed' | 'removed'
  descriptionChanged: boolean
  beforeDescription: string | null
  afterDescription: string | null
  schemaChanged: boolean
  beforeSchema: string | null
  afterSchema: string | null
  truncated: boolean
}

export type WireMcpOAuthErrorCode =
  | 'oauth_failed'
  | 'oauth_expired'
  | 'oauth_denied'
  | 'browser_unavailable'
  | 'oauth_invalid_response'

export interface WireMcpOAuthState {
  phase: 'starting' | 'waiting' | 'failed' | 'expired'
  kind: 'browser' | 'device' | 'open' | null
  openedOnHost: boolean
  userCode: string | null
  verificationLocation: string | null
  expiresAt: number | null
  errorCode: WireMcpOAuthErrorCode | null
}

export interface WireExternalMcpStatus {
  enabled: boolean
  httpEnabled: boolean
  configuredPort: number
  httpUrl: string | null
  httpPort: number | null
  httpToken: string | null
  httpTokenMasked: string | null
  httpError: string | null
  bridgeCommand: string | null
  bridgeArgs: string[]
  toolCount: number
  activeConnections: number
}

export interface WireCliAgentsCommand {
  command: string
  args: string[]
}

export type CliAgentsPatch = Pick<CliAgentsSettings, 'enabled'>

export interface WireMcpDiscoveryNotice {
  notice: string | null
  newCount: number
  totalCount: number
  errorCount: number
}

export type ExternalMcpPatch = Partial<ExternalMcpSettings>

export interface McpLifecycleSettingsAdapter {
  snapshot(): SettingsFile
  readTrustedSnapshot?(): Promise<SettingsFile>
  mutate(transform: (current: SettingsFile) => SettingsFile): Promise<void>
}

export interface McpLifecycleRemoteAdmin {
  getSettings(): Promise<Partial<Pick<HostSettingsPart, 'mcp' | 'marketplace' | 'cloud'>>>
  updateSettings(
    patch: SettingsPatch,
  ): Promise<Partial<Pick<HostSettingsPart, 'mcp' | 'marketplace' | 'cloud'>>>
}

export interface McpLifecycleOptions {
  settings?: McpLifecycleSettingsAdapter
  remoteAdmin?: McpLifecycleRemoteAdmin
}

const EXTERNAL_MCP_PATCH_KEYS = new Set(['enabled', 'httpEnabled', 'port'])
const CLI_AGENTS_PATCH_KEYS = new Set(['enabled'])
const EXTERNAL_MCP_RESYNC_DELAY_MS = 150

export interface WireMcpDetail<TStatus, TTool> {
  kind: 'mcp'
  status: TStatus
  tools: TTool[] | null
  toolGuard: McpToolGuard | null
  addedTools: string[]
  changedTools: string[]
  removedTools: string[]
  toolDiffs: WireMcpToolDiff[]
  toolDiffTruncated: boolean
  diffReviewHandle: string | null
  instances: WireMcpInstance[]
  instancesError: boolean
  sessionState: WireMcpSessionState | null
  oauth: WireMcpOAuthState | null
}

interface ActiveMcpOAuth {
  // Host loginId stays strictly inside Node memory; never serialized to UI or logs.
  loginId: string
  serverId: string
  phase: 'starting' | 'waiting'
  kind: 'browser' | 'device' | 'open'
  openedOnHost: boolean
  userCode: string | null
  verificationLocation: string | null
  expiresAt: number
  errorCode: WireMcpOAuthErrorCode | null
  timer: ReturnType<typeof setTimeout> | null
}

interface StagedDiffReview {
  handle: string
  serverId: string
  digest: string
  pendingNames: Set<string>
  createdAt: number
}

export interface McpLifecycleHelpers<TStatus, TTool, TBuiltin> {
  isSafeMcpId(id: string): boolean
  sanitizeMultilineText(value: unknown, maxLen: number): string
  nonNegInt(value: unknown): number
  projectMcpStatus(
    insight: McpServerInsight,
    connections: MarketConnections,
    checks: Record<string, McpCheck>,
    toolChanges: readonly McpToolChanges[],
    keys: MarketKeyState,
  ): TStatus | null
  projectMcpTool(tool: McpToolInfo): TTool | null
  projectBuiltinMcp(status: McpStatus | null): TBuiltin | null
  emitOAuth?(
    serverId: string,
    connectionState: 'connected' | 'disconnected' | 'needs-reconnect' | 'error' | null,
    oauth: WireMcpOAuthState | null,
  ): void
}

export function isDiffReviewHandle(value: unknown): value is string {
  return typeof value === 'string' && DIFF_HANDLE_RE.test(value)
}

export function isSafeMcpNoticeId(value: unknown): value is string {
  if (typeof value !== 'string') return false
  if (value.length === 0 || value.length > MAX_NOTICE_ID_CHARS) return false
  if (value.trim() !== value) return false
  return !/[\p{Cc}\ud800-\udfff\s]/u.test(value)
}

export function parseExternalMcpPatch(raw: unknown): ExternalMcpPatch {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (!EXTERNAL_MCP_PATCH_KEYS.has(key)) {
      throw new PreviewError('unexpected_field')
    }
  }
  const patch: ExternalMcpPatch = {}
  if (raw.enabled !== undefined) {
    if (typeof raw.enabled !== 'boolean') throw new PreviewError('invalid_request')
    patch.enabled = raw.enabled
  }
  if (raw.httpEnabled !== undefined) {
    if (typeof raw.httpEnabled !== 'boolean') throw new PreviewError('invalid_request')
    patch.httpEnabled = raw.httpEnabled
  }
  if (raw.port !== undefined) {
    if (!isValidExternalMcpPort(raw.port)) throw new PreviewError('invalid_request')
    patch.port = raw.port
  }
  if (patch.enabled === undefined && patch.httpEnabled === undefined && patch.port === undefined) {
    throw new PreviewError('invalid_request')
  }
  return patch
}

export function parseCliAgentsPatch(raw: unknown): CliAgentsPatch {
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(raw)) {
    if (!CLI_AGENTS_PATCH_KEYS.has(key)) {
      throw new PreviewError('unexpected_field')
    }
  }
  if (typeof raw.enabled !== 'boolean') {
    throw new PreviewError('invalid_request')
  }
  return { enabled: raw.enabled }
}

export function maskExternalMcpToken(token: string): string {
  if (token.length <= 16) return '••••••••••••••••'
  return `${token.slice(0, 12)}••••••••••••${token.slice(-4)}`
}

function sanitizeLoopbackHttpUrl(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const trimmed = value.trim()
  if (
    trimmed.length === 0 ||
    /[\p{Cc}\ud800-\udfff]/u.test(trimmed) ||
    !LOOPBACK_HTTP_URL_RE.test(trimmed)
  ) {
    return null
  }
  return trimmed
}

function sanitizePortNumber(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isSafeInteger(value)) return null
  if (value < 0 || value > 65_535) return null
  return value
}

function sanitizeExternalToken(value: unknown): string | null {
  if (typeof value !== 'string') return null
  if (value.length === 0 || /[\p{Cc}\ud800-\udfff\s]/u.test(value)) {
    return null
  }
  return value
}

/**
 * Validates a copyable bridge command or argument without ever truncating it.
 * Rejects control characters or lone surrogates instead of mutating paths/flags.
 */
function sanitizeBridgeSegment(value: unknown): string | null {
  if (typeof value !== 'string' || value.length === 0) return null
  if (/[\p{Cc}\ud800-\udfff]/u.test(value)) return null
  return value
}

function sanitizeSingleLineError(value: unknown): string | null {
  if (typeof value !== 'string') return null
  const clean = value
    .replace(/[\r\n\0]+/g, ' ')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
    .trim()
  return clean.length > 0 ? clean : null
}

function sanitizeDiffText(value: string): string {
  return redactMcpPreviewUrlsInText(value)
    .replace(/\r\n?/g, '\n')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ''))
}

export function projectExternalMcpStatus(
  raw: ExternalMcpStatus | null | undefined,
): WireExternalMcpStatus | null {
  if (!raw || typeof raw !== 'object') return null
  const httpToken = sanitizeExternalToken(raw.httpToken)
  const configuredPort = sanitizePortNumber(raw.configuredPort) ?? 0
  const httpPort = sanitizePortNumber(raw.httpPort)
  const bridgeCommand = sanitizeBridgeSegment(raw.bridgeCommand)
  const bridgeArgs = Array.isArray(raw.bridgeArgs)
    ? raw.bridgeArgs
        .map((arg) => sanitizeBridgeSegment(arg))
        .filter((arg): arg is string => arg !== null)
    : []
  const toolCount =
    typeof raw.toolCount === 'number' && Number.isFinite(raw.toolCount)
      ? Math.max(0, Math.floor(raw.toolCount))
      : 0
  const activeConnections =
    typeof raw.activeConnections === 'number' && Number.isFinite(raw.activeConnections)
      ? Math.max(0, Math.floor(raw.activeConnections))
      : 0

  return {
    enabled: raw.enabled === true,
    httpEnabled: raw.httpEnabled === true,
    configuredPort,
    httpUrl: sanitizeLoopbackHttpUrl(raw.httpUrl),
    httpPort: httpPort && httpPort > 0 ? httpPort : null,
    httpToken,
    httpTokenMasked: httpToken ? maskExternalMcpToken(httpToken) : null,
    httpError: sanitizeSingleLineError(raw.httpError),
    bridgeCommand,
    bridgeArgs,
    toolCount,
    activeConnections,
  }
}

/**
 * Validates the host-provided `kettu agents` command without truncating paths or flags.
 * Rejects the whole command if the executable or any argument contains control characters
 * or lone surrogates, so positional arguments like `--data <dir>` are never silently dropped.
 */
export function projectCliAgentsCommand(
  raw: CliAgentsCommand | null | undefined,
): WireCliAgentsCommand | null {
  if (!raw || typeof raw !== 'object') return null
  const command = sanitizeBridgeSegment(raw.command)
  if (!command || !Array.isArray(raw.args)) return null
  const args: string[] = []
  for (const item of raw.args) {
    const clean = sanitizeBridgeSegment(item)
    if (clean === null) return null
    args.push(clean)
  }
  return { command, args }
}

/**
 * Validates an MCP tool name without mutating it (no trim), so the displayed name
 * strictly equals the raw host tool name. Rejects empty, overly long, leading/trailing
 * whitespace, control/surrogate characters, and URL-like strings.
 */
export function strictToolName(value: unknown): string | null {
  if (typeof value !== 'string') return null
  if (value.length === 0 || value.length > MAX_TOOL_NAME_CHARS) return null
  if (value.trim() !== value) return null
  if (/[\p{Cc}\ud800-\udfff]/u.test(value) || value.includes('://')) return null
  return value
}

function projectRunState(raw: McpRunState | undefined): {
  runState: WireMcpRunState
  instances: number
} {
  const s = raw?.state
  const runState: WireMcpRunState =
    s === 'running' ||
    s === 'idle' ||
    s === 'starting' ||
    s === 'needs-sign-in' ||
    s === 'by-agent' ||
    s === 'error'
      ? s
      : 'idle'
  const instances =
    raw?.state === 'running' && typeof raw.instances === 'number' && Number.isFinite(raw.instances)
      ? Math.max(0, Math.floor(raw.instances))
      : 0
  return { runState, instances }
}

function safeTimestamp(value: unknown): number | null {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) return null
  return Math.floor(value)
}

export function projectToolDiffs(rawDiffs: readonly McpToolDiff[]): {
  diffs: WireMcpToolDiff[]
  pendingNames: string[]
  truncated: boolean
} {
  let anyTruncated = false
  const diffs: WireMcpToolDiff[] = []
  const pendingNames: string[] = []
  const seen = new Set<string>()

  for (const entry of rawDiffs) {
    if (!entry || typeof entry !== 'object') {
      anyTruncated = true
      continue
    }
    const name = strictToolName(entry.name)
    if (!name || seen.has(name)) {
      anyTruncated = true
      continue
    }
    if (entry.kind !== 'added' && entry.kind !== 'changed' && entry.kind !== 'removed') {
      anyTruncated = true
      continue
    }
    const missingDef =
      (entry.kind === 'added' && !entry.after) ||
      (entry.kind === 'changed' && (!entry.before || !entry.after)) ||
      (entry.kind === 'removed' && !entry.before)
    const nameMismatch =
      (entry.before !== null && entry.before !== undefined && entry.before.name !== name) ||
      (entry.after !== null && entry.after !== undefined && entry.after.name !== name)
    if (missingDef || nameMismatch) {
      anyTruncated = true
      continue
    }
    seen.add(name)

    const rawBeforeDesc = entry.before ? (entry.before.description ?? '') : null
    const rawAfterDesc = entry.after ? (entry.after.description ?? '') : null
    const beforeDescription = rawBeforeDesc === null ? null : sanitizeDiffText(rawBeforeDesc)
    const afterDescription = rawAfterDesc === null ? null : sanitizeDiffText(rawAfterDesc)

    const beforeSchemaFmt = entry.before ? formatSchema(entry.before.inputSchema) : null
    const afterSchemaFmt = entry.after ? formatSchema(entry.after.inputSchema) : null
    const itemTruncated = Boolean(beforeSchemaFmt?.truncated) || Boolean(afterSchemaFmt?.truncated)

    if (itemTruncated) {
      anyTruncated = true
    }

    const descriptionChanged = (rawBeforeDesc ?? '') !== (rawAfterDesc ?? '')
    const schemaChanged =
      (beforeSchemaFmt?.text ?? null) !== (afterSchemaFmt?.text ?? null) ||
      Boolean(beforeSchemaFmt?.truncated) ||
      Boolean(afterSchemaFmt?.truncated)

    if (entry.kind === 'added' || entry.kind === 'changed') {
      pendingNames.push(name)
    }

    diffs.push({
      name,
      kind: entry.kind,
      descriptionChanged,
      beforeDescription,
      afterDescription,
      schemaChanged,
      beforeSchema: beforeSchemaFmt?.text ?? null,
      afterSchema: afterSchemaFmt?.text ?? null,
      truncated: itemTruncated,
    })
  }

  return { diffs, pendingNames, truncated: anyTruncated }
}

function formatSchema(schema: unknown): { text: string; truncated: boolean } {
  let raw: string
  try {
    raw = canonicalJsonString(schema ?? {}, 2)
  } catch {
    return { text: '', truncated: true }
  }
  const normalized = raw.replace(/\r\n?/g, '\n')
  const clean = sanitizeDiffText(normalized)
  return { text: clean, truncated: clean !== normalized }
}

function settled<T>(result: PromiseSettledResult<T>): { value: T | null; ok: boolean } {
  return result.status === 'fulfilled'
    ? { value: result.value, ok: true }
    : { value: null, ok: false }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function safeLoginId(value: unknown): string | null {
  if (typeof value !== 'string' || value.length === 0 || value.length > MAX_LOGIN_ID_CHARS) {
    return null
  }
  if (/[\p{Cc}\ud800-\udfff\s]/u.test(value)) return null
  return value
}

function projectRawConnectionState(
  conn: MarketConnection | undefined,
): 'connected' | 'disconnected' | 'needs-reconnect' | 'error' | null {
  if (!conn || typeof conn !== 'object') return null
  if (
    conn.state === 'connected' ||
    conn.state === 'disconnected' ||
    conn.state === 'needs-reconnect' ||
    conn.state === 'error'
  ) {
    return conn.state
  }
  return null
}

function classifyOAuthError(
  rawError?: string,
  connection?: MarketConnection,
): WireMcpOAuthErrorCode {
  const hint =
    typeof rawError === 'string' && rawError
      ? rawError
      : connection?.state === 'error'
        ? connection.message
        : connection?.state === 'needs-reconnect'
          ? connection.reason
          : ''
  if (/expir|timed?\s*out/i.test(hint)) return 'oauth_expired'
  if (/denied|cancel|declin|reject/i.test(hint)) return 'oauth_denied'
  return 'oauth_failed'
}

export class MarketMcpLifecycle<TStatus, TTool, TBuiltin> {
  private readonly knownServers = new Set<string>()
  private readonly stagedReviews = new Map<string, StagedDiffReview>()
  private readonly activeOAuth = new Map<string, ActiveMcpOAuth>()
  private readonly oauthOutcomes = new Map<string, WireMcpOAuthState>()
  private readonly cancelledLogins = new Set<string>()
  private readonly resyncTimers = new Set<() => void>()
  private readonly settings?: McpLifecycleSettingsAdapter
  private readonly remoteAdmin?: McpLifecycleRemoteAdmin
  private closing = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly helpers: McpLifecycleHelpers<TStatus, TTool, TBuiltin>,
    options?: McpLifecycleOptions,
  ) {
    this.settings = options?.settings
    this.remoteAdmin = options?.remoteAdmin
  }

  setKnownServers(ids: Iterable<string>): void {
    this.knownServers.clear()
    for (const id of ids) {
      if (this.helpers.isSafeMcpId(id)) {
        this.knownServers.add(id)
      }
    }
  }

  invalidateServerReviews(serverId?: string): void {
    if (!serverId) {
      this.stagedReviews.clear()
      return
    }
    for (const [handle, review] of this.stagedReviews) {
      if (review.serverId === serverId) {
        this.stagedReviews.delete(handle)
      }
    }
  }

  private resolveActiveSessionId(rowId: number): string | null {
    try {
      const sessionId = this.ctx.session(rowId)
      if (!sessionId || !this.ctx.listed(sessionId)) return null
      return sessionId
    } catch {
      return null
    }
  }

  private requireLocalProfile(): void {
    let profile: unknown
    try {
      profile = this.ctx.profile
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (typeof profile !== 'string' || !isAbsolute(profile)) {
      throw new PreviewError('operation_restricted')
    }
  }

  private requireLocalOrRemoteAdmin(): void {
    if (this.remoteAdmin) return
    this.requireLocalProfile()
  }

  private canEditExternalMcp(): boolean {
    return Boolean(this.settings || this.remoteAdmin)
  }

  private canEditCliAgents(): boolean {
    // Only the computer itself may turn its local command line on or off, never a paired host.
    return Boolean(this.settings && !this.remoteAdmin)
  }

  private resolveCliSettings(): CliAgentsSettings {
    if (this.remoteAdmin || !this.settings) {
      return resolveCliAgentsSettings(undefined)
    }
    return resolveCliAgentsSettings(this.settings.snapshot().cli?.agents)
  }

  private projectHostCli(status: McpStatus | null | undefined): WireCliAgentsCommand | null {
    if (this.remoteAdmin) return null
    return projectCliAgentsCommand(status?.cli)
  }

  private async resolveExternalSettings(
    status: McpStatus | null | undefined,
  ): Promise<ExternalMcpSettings> {
    if (this.remoteAdmin) {
      try {
        const part = await this.remoteAdmin.getSettings()
        if (part?.mcp?.kettu?.external) {
          return resolveExternalMcpSettings(part.mcp.kettu.external)
        }
      } catch {
        // Fall through to runtime status projection when remote settings omit mcp.
      }
    } else if (this.settings) {
      return resolveExternalMcpSettings(this.settings.snapshot().mcp?.kettu?.external)
    }
    const ext = status?.external
    if (ext) {
      return resolveExternalMcpSettings({
        enabled: ext.enabled,
        httpEnabled: ext.httpEnabled,
        port: ext.configuredPort,
      })
    }
    return resolveExternalMcpSettings(undefined)
  }

  private externalStatusMatches(
    status: McpStatus | null | undefined,
    expected: ExternalMcpSettings,
  ): boolean {
    const ext = status?.external
    if (!ext) return false
    return (
      ext.enabled === expected.enabled &&
      ext.httpEnabled === expected.httpEnabled &&
      ext.configuredPort === expected.port
    )
  }

  private async readSyncedMcpStatus(expected: ExternalMcpSettings): Promise<McpStatus | null> {
    const first = await this.ctx.port.request('mcp.status', undefined).catch(() => null)
    if (this.closing || this.externalStatusMatches(first, expected)) return first
    await new Promise<void>((resolve) => {
      const finish = () => {
        clearTimeout(timer)
        this.resyncTimers.delete(finish)
        resolve()
      }
      const timer = setTimeout(finish, EXTERNAL_MCP_RESYNC_DELAY_MS)
      this.resyncTimers.add(finish)
    })
    if (this.closing) return first
    return (await this.ctx.port.request('mcp.status', undefined).catch(() => null)) ?? first
  }

  private async ensureInstalledOAuthServer(serverId: string): Promise<{
    insight: McpServerInsight
    connections: MarketConnections
    connection: MarketConnection
  }> {
    this.requireLocalOrRemoteAdmin()
    if (!this.helpers.isSafeMcpId(serverId)) {
      throw new PreviewError('invalid_request')
    }
    const [insightRes, connectionsRes] = await Promise.allSettled([
      this.ctx.port.request('market.mcpInsight', { serverId }),
      this.ctx.port.request('market.connections', undefined),
    ])
    const insightS = settled(insightRes)
    const connectionsS = settled(connectionsRes)
    if (!insightS.ok || !connectionsS.ok) {
      throw new PreviewError('request_failed')
    }
    const list = Array.isArray(insightS.value) ? insightS.value : []
    const matched = list.find((entry) => entry.serverId === serverId)
    if (!matched) {
      this.knownServers.delete(serverId)
      this.invalidateServerReviews(serverId)
      this.clearOAuthMemory(serverId, true)
      throw new PreviewError('not_found')
    }
    this.knownServers.add(serverId)

    const connections = isRecord(connectionsS.value)
      ? (connectionsS.value as MarketConnections)
      : {}
    const connection = Object.hasOwn(connections, serverId) ? connections[serverId] : undefined
    if (!projectRawConnectionState(connection)) {
      this.clearOAuthMemory(serverId, true)
      throw new PreviewError('operation_restricted')
    }
    return { insight: matched, connections, connection: connection! }
  }

  private async refreshProjectedStatus(serverId: string): Promise<{
    status: TStatus
    connectionState: 'connected' | 'disconnected' | 'needs-reconnect' | 'error' | null
  } | null> {
    const [insightRes, connectionsRes, checksRes, toolChangesRes, keysRes] =
      await Promise.allSettled([
        this.ctx.port.request('market.mcpInsight', { serverId }),
        this.ctx.port.request('market.connections', undefined),
        this.ctx.port.request('market.mcpChecks', undefined),
        this.ctx.port.request('market.mcpToolChanges', undefined),
        this.ctx.port.request('market.keys', undefined),
      ])
    const insightS = settled(insightRes)
    const matched = (Array.isArray(insightS.value) ? insightS.value : []).find(
      (entry) => entry.serverId === serverId,
    )
    if (!matched) return null
    const connections = isRecord(settled(connectionsRes).value)
      ? (settled(connectionsRes).value as MarketConnections)
      : {}
    const checks = isRecord(settled(checksRes).value)
      ? (settled(checksRes).value as Record<string, McpCheck>)
      : {}
    const toolChanges = Array.isArray(settled(toolChangesRes).value)
      ? (settled(toolChangesRes).value as McpToolChanges[])
      : []
    const keys = isRecord(settled(keysRes).value) ? (settled(keysRes).value as MarketKeyState) : {}
    const status = this.helpers.projectMcpStatus(matched, connections, checks, toolChanges, keys)
    if (!status) return null
    const connection = Object.hasOwn(connections, serverId) ? connections[serverId] : undefined
    return {
      status,
      connectionState: projectRawConnectionState(connection),
    }
  }

  private toWireOAuth(entry: ActiveMcpOAuth): WireMcpOAuthState {
    return {
      phase: entry.phase,
      kind: entry.kind,
      openedOnHost: entry.kind === 'browser' ? entry.openedOnHost : false,
      userCode: entry.kind === 'device' ? entry.userCode : null,
      verificationLocation: entry.kind === 'device' ? entry.verificationLocation : null,
      expiresAt: entry.expiresAt,
      errorCode: entry.errorCode,
    }
  }

  private clearActiveTimer(entry: ActiveMcpOAuth): void {
    if (entry.timer !== null) {
      clearTimeout(entry.timer)
      entry.timer = null
    }
  }

  private clearOAuthMemory(serverId: string, clearOutcome: boolean): ActiveMcpOAuth | null {
    const active = this.activeOAuth.get(serverId) ?? null
    if (active) {
      this.clearActiveTimer(active)
      active.userCode = null
      this.activeOAuth.delete(serverId)
    }
    if (clearOutcome) {
      this.oauthOutcomes.delete(serverId)
    }
    return active
  }

  private trackCancelledLogin(loginId: string): void {
    if (this.cancelledLogins.size >= 64) {
      const oldest = this.cancelledLogins.values().next().value
      if (oldest) this.cancelledLogins.delete(oldest)
    }
    this.cancelledLogins.add(loginId)
  }

  private expireActiveOAuth(serverId: string): void {
    const active = this.clearOAuthMemory(serverId, false)
    if (!active) return
    this.trackCancelledLogin(active.loginId)
    void this.ctx.port.request('market.cancelConnect', { loginId: active.loginId }).catch(() => {})
    const expired: WireMcpOAuthState = {
      phase: 'expired',
      kind: active.kind,
      openedOnHost: false,
      userCode: null,
      verificationLocation: null,
      expiresAt: null,
      errorCode: 'oauth_expired',
    }
    this.oauthOutcomes.set(serverId, expired)
    if (!this.closing) {
      this.helpers.emitOAuth?.(serverId, null, expired)
    }
  }

  private scheduleExpiry(
    serverId: string,
    loginId: string,
    delayMs: number,
  ): ReturnType<typeof setTimeout> {
    const timer = setTimeout(
      () => {
        const current = this.activeOAuth.get(serverId)
        if (!current || current.loginId !== loginId) return
        this.expireActiveOAuth(serverId)
      },
      Math.max(1, delayMs),
    )
    timer.unref?.()
    return timer
  }

  oauthStateFor(serverId: string): WireMcpOAuthState | null {
    const active = this.activeOAuth.get(serverId)
    if (active) {
      if (Date.now() >= active.expiresAt) {
        this.expireActiveOAuth(serverId)
        return this.oauthOutcomes.get(serverId) ?? null
      }
      return this.toWireOAuth(active)
    }
    return this.oauthOutcomes.get(serverId) ?? null
  }

  private async ensureKnownServer(serverId: string): Promise<McpServerInsight> {
    if (!this.helpers.isSafeMcpId(serverId)) {
      throw new PreviewError('invalid_request')
    }
    const list = await this.ctx.port.request('market.mcpInsight', { serverId })
    const matched = (Array.isArray(list) ? list : []).find((entry) => entry.serverId === serverId)
    if (!matched) {
      this.knownServers.delete(serverId)
      this.invalidateServerReviews(serverId)
      throw new PreviewError('not_found')
    }
    this.knownServers.add(serverId)
    return matched
  }

  private projectInstances(
    raw: readonly McpInstanceInfo[],
    activeSessionId: string | null,
  ): WireMcpInstance[] {
    const out: WireMcpInstance[] = []
    for (const inst of raw) {
      if (!inst || typeof inst !== 'object') continue
      const sharing: WireMcpInstance['sharing'] =
        inst.sharing === 'session' ||
        inst.sharing === 'folder' ||
        inst.sharing === 'all' ||
        inst.sharing === 'link'
          ? inst.sharing
          : 'session'
      out.push({
        sharing,
        running: inst.running === true,
        forCurrentSession: Boolean(activeSessionId && inst.sessionId === activeSessionId),
        startedAt: safeTimestamp(inst.startedAt),
        lastCallAt: safeTimestamp(inst.lastCallAt),
        stopsAt: safeTimestamp(inst.stopsAt),
      })
    }
    return out
  }

  private projectSessionState(
    servers: readonly SessionMcpServer[],
    serverId: string,
  ): WireMcpSessionState | null {
    const entry = servers.find((s) => s && s.serverId === serverId)
    if (!entry) return null
    const { runState, instances } = projectRunState(entry.state)
    return {
      runState,
      instances,
      tools:
        typeof entry.tools === 'number' && Number.isFinite(entry.tools)
          ? this.helpers.nonNegInt(entry.tools)
          : null,
      tokens:
        typeof entry.tokens === 'number' && Number.isFinite(entry.tokens)
          ? this.helpers.nonNegInt(entry.tokens)
          : null,
      off: entry.off === true,
      routed: entry.routed === true,
      project: entry.project === true,
    }
  }

  private stageReview(serverId: string, digest: string, pendingNames: readonly string[]): string {
    this.invalidateServerReviews(serverId)
    if (this.stagedReviews.size >= MAX_STAGED_REVIEWS) {
      const oldest = this.stagedReviews.keys().next().value
      if (oldest) this.stagedReviews.delete(oldest)
    }
    const handle = `mcpdiff_${randomBytes(16).toString('hex')}`
    this.stagedReviews.set(handle, {
      handle,
      serverId,
      digest,
      pendingNames: new Set(pendingNames),
      createdAt: Date.now(),
    })
    return handle
  }

  async loadMcpDetail(
    rowId: number,
    serverId: string,
  ): Promise<WireMcpDetail<TStatus, TTool> | null> {
    if (!this.helpers.isSafeMcpId(serverId)) {
      throw new PreviewError('invalid_request')
    }
    const activeSessionId = this.resolveActiveSessionId(rowId)

    const [
      insightRes,
      connectionsRes,
      checksRes,
      toolChangesRes,
      keysRes,
      instancesRes,
      sessionServersRes,
    ] = await Promise.allSettled([
      this.ctx.port.request('market.mcpInsight', { serverId }),
      this.ctx.port.request('market.connections', undefined),
      this.ctx.port.request('market.mcpChecks', undefined),
      this.ctx.port.request('market.mcpToolChanges', undefined),
      this.ctx.port.request('market.keys', undefined),
      this.ctx.port.request('market.mcpInstances', { serverId }),
      activeSessionId
        ? this.ctx.port.request('sessions.mcpServers', { sessionId: activeSessionId })
        : Promise.resolve(null),
    ])

    const insightS = settled(insightRes)
    if (!insightS.ok) throw new PreviewError('request_failed')
    const list = Array.isArray(insightS.value) ? insightS.value : []
    const matched = list.find((entry) => entry.serverId === serverId)
    if (!matched) {
      this.knownServers.delete(serverId)
      this.invalidateServerReviews(serverId)
      return null
    }
    this.knownServers.add(serverId)

    const connections = isRecord(settled(connectionsRes).value)
      ? (settled(connectionsRes).value as MarketConnections)
      : {}
    const checks = isRecord(settled(checksRes).value)
      ? (settled(checksRes).value as Record<string, McpCheck>)
      : {}
    const toolChanges = Array.isArray(settled(toolChangesRes).value)
      ? (settled(toolChangesRes).value as McpToolChanges[])
      : []
    const keys = isRecord(settled(keysRes).value) ? (settled(keysRes).value as MarketKeyState) : {}

    const status = this.helpers.projectMcpStatus(matched, connections, checks, toolChanges, keys)
    if (!status) return null
    if (!Object.hasOwn(connections, serverId)) {
      this.clearOAuthMemory(serverId, true)
    }

    const tools = Array.isArray(matched.tools)
      ? matched.tools
          .map((tool) => this.helpers.projectMcpTool(tool))
          .filter((tool): tool is TTool => tool !== null)
      : null

    const changes = matched.changes ?? toolChanges.find((c) => c.serverId === serverId) ?? null
    const safeNames = (arr: readonly string[] | undefined) =>
      (Array.isArray(arr) ? arr : [])
        .map((n) => strictToolName(n))
        .filter((n): n is string => n !== null)

    const addedTools = safeNames(changes?.added)
    const changedTools = safeNames(changes?.changed)
    const removedTools = safeNames(changes?.removed)
    const toolGuard: McpToolGuard | null =
      changes?.guard === 'hold' || changes?.guard === 'note' || changes?.guard === 'by-agent'
        ? changes.guard
        : null

    let toolDiffs: WireMcpToolDiff[] = []
    let toolDiffTruncated = false
    let diffReviewHandle: string | null = null

    const hasPendingOrRemoved =
      changedCount(changes) > 0 ||
      removedTools.length > 0 ||
      Boolean(matched.tools?.some((t) => Boolean(t.change) || t.held === true))

    if (hasPendingOrRemoved) {
      try {
        const rawDiffs = await this.ctx.port.request('market.mcpToolDiff', { serverId })
        if (Array.isArray(rawDiffs) && rawDiffs.length > 0) {
          const projected = projectToolDiffs(rawDiffs)
          toolDiffs = projected.diffs
          toolDiffTruncated = projected.truncated
          if (projected.pendingNames.length > 0 && !projected.truncated) {
            const digest = toolDiffDigest(rawDiffs)
            diffReviewHandle = this.stageReview(serverId, digest, projected.pendingNames)
          } else {
            this.invalidateServerReviews(serverId)
          }
        } else {
          this.invalidateServerReviews(serverId)
        }
      } catch {
        this.invalidateServerReviews(serverId)
        toolDiffTruncated = true
      }
    } else {
      this.invalidateServerReviews(serverId)
    }

    const instancesS = settled(instancesRes)
    const instances =
      instancesS.ok && Array.isArray(instancesS.value)
        ? this.projectInstances(instancesS.value, activeSessionId)
        : []

    const sessionServersS = settled(sessionServersRes)
    const sessionState =
      sessionServersS.ok && Array.isArray(sessionServersS.value)
        ? this.projectSessionState(sessionServersS.value, serverId)
        : null

    return {
      kind: 'mcp',
      status,
      tools,
      toolGuard,
      addedTools,
      changedTools,
      removedTools,
      toolDiffs,
      toolDiffTruncated,
      diffReviewHandle,
      instances,
      instancesError: !instancesS.ok,
      sessionState,
      oauth: this.oauthStateFor(serverId),
    }
  }

  async checkMcpServer(serverId: string): Promise<{
    action: 'checkMcpServer'
    serverId: string
    status: TStatus
  }> {
    if (!this.knownServers.has(serverId)) {
      await this.ensureKnownServer(serverId)
    } else if (!this.helpers.isSafeMcpId(serverId)) {
      throw new PreviewError('invalid_request')
    }

    await this.ctx.port.request('market.checkMcp', { serverId })

    const [insightRes, connectionsRes, checksRes, toolChangesRes, keysRes] =
      await Promise.allSettled([
        this.ctx.port.request('market.mcpInsight', { serverId }),
        this.ctx.port.request('market.connections', undefined),
        this.ctx.port.request('market.mcpChecks', undefined),
        this.ctx.port.request('market.mcpToolChanges', undefined),
        this.ctx.port.request('market.keys', undefined),
      ])

    const insightS = settled(insightRes)
    const matched = (Array.isArray(insightS.value) ? insightS.value : []).find(
      (entry) => entry.serverId === serverId,
    )
    if (!matched) {
      throw new PreviewError('not_found')
    }
    const connections = isRecord(settled(connectionsRes).value)
      ? (settled(connectionsRes).value as MarketConnections)
      : {}
    const checks = isRecord(settled(checksRes).value)
      ? (settled(checksRes).value as Record<string, McpCheck>)
      : {}
    const toolChanges = Array.isArray(settled(toolChangesRes).value)
      ? (settled(toolChangesRes).value as McpToolChanges[])
      : []
    const keys = isRecord(settled(keysRes).value) ? (settled(keysRes).value as MarketKeyState) : {}

    const status = this.helpers.projectMcpStatus(matched, connections, checks, toolChanges, keys)
    if (!status) throw new PreviewError('request_failed')

    return {
      action: 'checkMcpServer',
      serverId,
      status,
    }
  }

  async reconnectSessionMcp(
    rowId: number,
    serverId: string,
  ): Promise<{
    action: 'reconnectSessionMcp'
    serverId: string
    status: TStatus
    sessionState: WireMcpSessionState | null
  }> {
    if (!this.knownServers.has(serverId)) {
      await this.ensureKnownServer(serverId)
    }
    const sessionId = this.resolveActiveSessionId(rowId)
    if (!sessionId) {
      throw new PreviewError('not_found')
    }

    const beforeServers = await this.ctx.port.request('sessions.mcpServers', { sessionId })
    const handed = (Array.isArray(beforeServers) ? beforeServers : []).find(
      (s) => s.serverId === serverId,
    )
    if (!handed) {
      throw new PreviewError('not_found')
    }
    if (!handed.routed) {
      throw new PreviewError('conflict')
    }

    await this.ctx.port.request('sessions.mcpServer', {
      sessionId,
      serverId,
      action: 'reconnect',
    })

    const [insightRes, connectionsRes, checksRes, toolChangesRes, keysRes, afterServersRes] =
      await Promise.allSettled([
        this.ctx.port.request('market.mcpInsight', { serverId }),
        this.ctx.port.request('market.connections', undefined),
        this.ctx.port.request('market.mcpChecks', undefined),
        this.ctx.port.request('market.mcpToolChanges', undefined),
        this.ctx.port.request('market.keys', undefined),
        this.ctx.port.request('sessions.mcpServers', { sessionId }),
      ])

    const insightS = settled(insightRes)
    const matched = (Array.isArray(insightS.value) ? insightS.value : []).find(
      (entry) => entry.serverId === serverId,
    )
    if (!matched) throw new PreviewError('not_found')
    const connections = isRecord(settled(connectionsRes).value)
      ? (settled(connectionsRes).value as MarketConnections)
      : {}
    const checks = isRecord(settled(checksRes).value)
      ? (settled(checksRes).value as Record<string, McpCheck>)
      : {}
    const toolChanges = Array.isArray(settled(toolChangesRes).value)
      ? (settled(toolChangesRes).value as McpToolChanges[])
      : []
    const keys = isRecord(settled(keysRes).value) ? (settled(keysRes).value as MarketKeyState) : {}

    const status = this.helpers.projectMcpStatus(matched, connections, checks, toolChanges, keys)
    if (!status) throw new PreviewError('request_failed')

    const afterServersS = settled(afterServersRes)
    const sessionState =
      afterServersS.ok && Array.isArray(afterServersS.value)
        ? this.projectSessionState(afterServersS.value, serverId)
        : null

    return {
      action: 'reconnectSessionMcp',
      serverId,
      status,
      sessionState,
    }
  }

  async acceptMcpTools(
    rowId: number,
    serverId: string,
    handle: string,
    names: readonly string[],
  ): Promise<{
    action: 'acceptMcpTools'
    serverId: string
    acceptedNames: string[]
    detail: WireMcpDetail<TStatus, TTool>
  }> {
    if (!this.helpers.isSafeMcpId(serverId)) {
      throw new PreviewError('invalid_request')
    }
    const staged = this.stagedReviews.get(handle)
    if (!staged) {
      throw new PreviewError('not_found')
    }
    // Consume one-shot handle immediately so stale or replayed confirmations are impossible.
    this.stagedReviews.delete(handle)

    if (Date.now() - staged.createdAt >= REVIEW_TTL_MS) {
      throw new PreviewError('not_found')
    }
    if (staged.serverId !== serverId || !this.knownServers.has(serverId)) {
      throw new PreviewError('conflict')
    }

    const deduped: string[] = []
    const seen = new Set<string>()
    for (const rawName of names) {
      const exact = strictToolName(rawName)
      if (!exact || !staged.pendingNames.has(exact)) {
        throw new PreviewError('invalid_request')
      }
      if (!seen.has(exact)) {
        seen.add(exact)
        deduped.push(exact)
      }
    }
    if (deduped.length === 0) {
      throw new PreviewError('invalid_request')
    }

    // Re-read live tool diff before calling host, and ALSO pass expectedDiffDigest so the host
    // atomically verifies the full diff synchronously right before mutating accepted tools.
    const liveDiffs = await this.ctx.port.request('market.mcpToolDiff', { serverId })
    if (!Array.isArray(liveDiffs) || liveDiffs.length === 0) {
      throw new PreviewError('conflict')
    }
    const liveDigest = toolDiffDigest(liveDiffs)
    if (liveDigest !== staged.digest) {
      throw new PreviewError('conflict')
    }

    try {
      await this.ctx.port.request('market.acceptMcpTools', {
        serverId,
        names: deduped,
        expectedDiffDigest: staged.digest,
      })
    } catch (error) {
      if (isRecord(error) && error.code === 'conflict') {
        throw new PreviewError('conflict')
      }
      throw error
    }

    const detail = await this.loadMcpDetail(rowId, serverId)
    if (!detail) {
      throw new PreviewError('not_found')
    }

    return {
      action: 'acceptMcpTools',
      serverId,
      acceptedNames: deduped,
      detail,
    }
  }

  async connectMcpOAuth(serverId: string): Promise<{
    action: 'connectMcpOAuth'
    serverId: string
    status: TStatus
    oauth: WireMcpOAuthState | null
  }> {
    await this.ensureInstalledOAuthServer(serverId)
    const previous = this.clearOAuthMemory(serverId, true)
    if (previous) {
      this.trackCancelledLogin(previous.loginId)
    }

    let start: ConnectStart
    try {
      start = await this.ctx.port.request('market.connect', {
        serverId,
        openOnHost: true,
      })
    } catch (error) {
      if (isRecord(error) && error.code === 'not_found') {
        this.knownServers.delete(serverId)
        throw new PreviewError('not_found')
      }
      const failed: WireMcpOAuthState = {
        phase: 'failed',
        kind: null,
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt: null,
        errorCode: classifyOAuthError(
          isRecord(error) && typeof error.message === 'string' ? error.message : undefined,
        ),
      }
      this.oauthOutcomes.set(serverId, failed)
      const refreshed = await this.refreshProjectedStatus(serverId)
      if (!refreshed) throw new PreviewError('request_failed')
      return {
        action: 'connectMcpOAuth',
        serverId,
        status: refreshed.status,
        oauth: failed,
      }
    }

    const now = Date.now()
    const loginId = isRecord(start) ? safeLoginId(start.loginId) : null
    if (!loginId) {
      const failed: WireMcpOAuthState = {
        phase: 'failed',
        kind: null,
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt: null,
        errorCode: 'oauth_invalid_response',
      }
      this.oauthOutcomes.set(serverId, failed)
    } else if (start.kind === 'browser') {
      // Discard start.url immediately: never store, log, or send OAuth authorization URLs to UI.
      const expiresAt = now + BROWSER_OAUTH_TTL_MS
      const openedOnHost = start.openedOnHost === true
      const entry: ActiveMcpOAuth = {
        loginId,
        serverId,
        phase: 'waiting',
        kind: 'browser',
        openedOnHost,
        userCode: null,
        verificationLocation: null,
        expiresAt,
        errorCode: openedOnHost ? null : 'browser_unavailable',
        timer: this.scheduleExpiry(serverId, loginId, BROWSER_OAUTH_TTL_MS),
      }
      this.activeOAuth.set(serverId, entry)
    } else if (start.kind === 'device') {
      const userCode =
        typeof start.userCode === 'string' && DEVICE_USER_CODE_RE.test(start.userCode)
          ? start.userCode
          : null
      const verificationLocation = sanitizeDeviceVerificationLocation(start.verificationUri)
      const rawExpiresAt =
        typeof start.expiresAt === 'number' && Number.isFinite(start.expiresAt)
          ? Math.floor(start.expiresAt)
          : null
      const expiresAt =
        rawExpiresAt !== null && rawExpiresAt > now
          ? Math.min(rawExpiresAt, now + MAX_DEVICE_OAUTH_TTL_MS)
          : null

      if (!userCode || !verificationLocation || expiresAt === null) {
        this.trackCancelledLogin(loginId)
        void this.ctx.port.request('market.cancelConnect', { loginId }).catch(() => {})
        this.oauthOutcomes.set(serverId, {
          phase: 'failed',
          kind: 'device',
          openedOnHost: false,
          userCode: null,
          verificationLocation: null,
          expiresAt: null,
          errorCode: 'oauth_invalid_response',
        })
      } else {
        const entry: ActiveMcpOAuth = {
          loginId,
          serverId,
          phase: 'waiting',
          kind: 'device',
          openedOnHost: false,
          userCode,
          verificationLocation,
          expiresAt,
          errorCode: null,
          timer: this.scheduleExpiry(serverId, loginId, expiresAt - now),
        }
        this.activeOAuth.set(serverId, entry)
      }
    } else if (start.kind === 'open') {
      const expiresAt = now + OPEN_OAUTH_TTL_MS
      const entry: ActiveMcpOAuth = {
        loginId,
        serverId,
        phase: 'starting',
        kind: 'open',
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt,
        errorCode: null,
        timer: this.scheduleExpiry(serverId, loginId, OPEN_OAUTH_TTL_MS),
      }
      this.activeOAuth.set(serverId, entry)
    } else {
      this.trackCancelledLogin(loginId)
      void this.ctx.port.request('market.cancelConnect', { loginId }).catch(() => {})
      this.oauthOutcomes.set(serverId, {
        phase: 'failed',
        kind: null,
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt: null,
        errorCode: 'oauth_invalid_response',
      })
    }

    const refreshed = await this.refreshProjectedStatus(serverId)
    if (!refreshed) throw new PreviewError('not_found')

    // If an open server already completed connection while refreshing, clear transient state.
    const current = this.activeOAuth.get(serverId)
    if (current && current.kind === 'open' && refreshed.connectionState === 'connected') {
      this.clearOAuthMemory(serverId, true)
    }

    return {
      action: 'connectMcpOAuth',
      serverId,
      status: refreshed.status,
      oauth: this.oauthStateFor(serverId),
    }
  }

  async reopenMcpOAuth(serverId: string): Promise<{
    action: 'reopenMcpOAuth'
    serverId: string
    opened: boolean
    oauth: WireMcpOAuthState | null
  }> {
    await this.ensureInstalledOAuthServer(serverId)
    const active = this.activeOAuth.get(serverId)
    if (!active || active.kind !== 'browser') {
      throw new PreviewError('not_found')
    }
    if (Date.now() >= active.expiresAt) {
      this.expireActiveOAuth(serverId)
      return {
        action: 'reopenMcpOAuth',
        serverId,
        opened: false,
        oauth: this.oauthStateFor(serverId),
      }
    }
    const { loginId } = active
    try {
      const res = await this.ctx.port.request('market.openConnect', { loginId })
      const opened = Boolean(isRecord(res) && res.opened === true)
      const latest = this.activeOAuth.get(serverId)
      if (latest && latest.loginId === loginId) {
        latest.openedOnHost = opened
        latest.errorCode = opened ? null : 'browser_unavailable'
      }
      return {
        action: 'reopenMcpOAuth',
        serverId,
        opened,
        oauth: this.oauthStateFor(serverId),
      }
    } catch (error) {
      const latest = this.activeOAuth.get(serverId)
      if (latest && latest.loginId === loginId) {
        if (isRecord(error) && error.code === 'not_found') {
          this.clearOAuthMemory(serverId, false)
          const expired: WireMcpOAuthState = {
            phase: 'expired',
            kind: 'browser',
            openedOnHost: false,
            userCode: null,
            verificationLocation: null,
            expiresAt: null,
            errorCode: 'oauth_expired',
          }
          this.oauthOutcomes.set(serverId, expired)
        } else {
          latest.openedOnHost = false
          latest.errorCode = 'browser_unavailable'
        }
      }
      return {
        action: 'reopenMcpOAuth',
        serverId,
        opened: false,
        oauth: this.oauthStateFor(serverId),
      }
    }
  }

  async cancelMcpOAuth(serverId: string): Promise<{
    action: 'cancelMcpOAuth'
    serverId: string
    cancelled: boolean
    status: TStatus | null
    oauth: null
  }> {
    this.requireLocalOrRemoteAdmin()
    if (!this.helpers.isSafeMcpId(serverId)) {
      throw new PreviewError('invalid_request')
    }
    const active = this.clearOAuthMemory(serverId, true)
    if (active) {
      this.trackCancelledLogin(active.loginId)
      await this.ctx.port
        .request('market.cancelConnect', { loginId: active.loginId })
        .catch(() => {})
    }
    const refreshed = await this.refreshProjectedStatus(serverId).catch(() => null)
    return {
      action: 'cancelMcpOAuth',
      serverId,
      cancelled: active !== null,
      status: refreshed?.status ?? null,
      oauth: null,
    }
  }

  async disconnectMcpOAuth(serverId: string): Promise<{
    action: 'disconnectMcpOAuth'
    serverId: string
    status: TStatus
    oauth: null
  }> {
    await this.ensureInstalledOAuthServer(serverId)
    const active = this.clearOAuthMemory(serverId, true)
    if (active) {
      this.trackCancelledLogin(active.loginId)
      await this.ctx.port
        .request('market.cancelConnect', { loginId: active.loginId })
        .catch(() => {})
    }
    await this.ctx.port.request('market.disconnect', { serverId })
    const refreshed = await this.refreshProjectedStatus(serverId)
    if (!refreshed) throw new PreviewError('not_found')
    return {
      action: 'disconnectMcpOAuth',
      serverId,
      status: refreshed.status,
      oauth: null,
    }
  }

  onConnectionChanged(event: {
    serverId: string
    connection: MarketConnection
    loginId?: string
    error?: string
  }): void {
    if (this.closing || !this.helpers.isSafeMcpId(event.serverId)) return
    const serverId = event.serverId
    const connectionState = projectRawConnectionState(event.connection)
    const active = this.activeOAuth.get(serverId)
    const hasTrackedOutcome = this.oauthOutcomes.has(serverId)
    const eventLoginId = event.loginId ? safeLoginId(event.loginId) : null

    if (eventLoginId && this.cancelledLogins.delete(eventLoginId)) {
      if (!active && !hasTrackedOutcome) return
    }

    if (eventLoginId && active && active.loginId !== eventLoginId) {
      // Stale event from a superseded login: never overwrite the newer active flow.
      return
    }

    if (connectionState === 'connected') {
      if (active || hasTrackedOutcome) {
        this.clearOAuthMemory(serverId, true)
        this.helpers.emitOAuth?.(serverId, 'connected', null)
        void this.ctx.port.request('market.checkMcp', { serverId }).catch(() => {})
      }
      return
    }

    if (active && (!eventLoginId || eventLoginId === active.loginId)) {
      const kind = active.kind
      this.clearOAuthMemory(serverId, false)
      const errorCode = classifyOAuthError(event.error, event.connection)
      const outcome: WireMcpOAuthState = {
        phase: errorCode === 'oauth_expired' ? 'expired' : 'failed',
        kind,
        openedOnHost: false,
        userCode: null,
        verificationLocation: null,
        expiresAt: null,
        errorCode,
      }
      this.oauthOutcomes.set(serverId, outcome)
      this.helpers.emitOAuth?.(serverId, connectionState, outcome)
      return
    }

    if (hasTrackedOutcome && connectionState === 'disconnected') {
      this.oauthOutcomes.delete(serverId)
      this.helpers.emitOAuth?.(serverId, connectionState, null)
    }
  }

  async retryBuiltinMcp(): Promise<{
    action: 'retryBuiltinMcp'
    builtin: TBuiltin
    external: WireExternalMcpStatus | null
    cli: WireCliAgentsCommand | null
  }> {
    const status = await this.ctx.port.request('mcp.retry', undefined)
    const builtin = this.helpers.projectBuiltinMcp(status)
    if (!builtin) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'retryBuiltinMcp',
      builtin,
      external: projectExternalMcpStatus(status?.external),
      cli: this.projectHostCli(status),
    }
  }

  public async editBuiltin(data: Record<string, unknown>): Promise<{ changed: boolean }> {
    if (this.closing) throw new PreviewError('request_failed')
    this.requireLocalOrRemoteAdmin()
    if (!this.canEditExternalMcp()) {
      throw new PreviewError('operation_restricted')
    }
    const store: BuiltinEditStore = this.remoteAdmin
      ? { kind: 'remote', remoteAdmin: this.remoteAdmin }
      : {
          kind: 'local',
          settings: {
            readTrustedSnapshot: () =>
              this.settings!.readTrustedSnapshot
                ? this.settings!.readTrustedSnapshot()
                : Promise.resolve(this.settings!.snapshot()),
            mutate: (transform) => this.settings!.mutate(transform),
          },
        }
    return applyBuiltinEdit(this.ctx.port, store, data)
  }

  async loadExternalMcpStatus(): Promise<{
    action: 'externalMcpStatus'
    builtin: TBuiltin | null
    external: WireExternalMcpStatus | null
    settings: ExternalMcpSettings
    canEdit: boolean
    cli: WireCliAgentsCommand | null
    cliSettings: CliAgentsSettings
    canEditCli: boolean
  }> {
    this.requireLocalOrRemoteAdmin()
    const status = await this.ctx.port.request('mcp.status', undefined)
    const settings = await this.resolveExternalSettings(status)
    return {
      action: 'externalMcpStatus',
      builtin: this.helpers.projectBuiltinMcp(status),
      external: projectExternalMcpStatus(status?.external),
      settings,
      canEdit: this.canEditExternalMcp(),
      cli: this.projectHostCli(status),
      cliSettings: this.resolveCliSettings(),
      canEditCli: this.canEditCliAgents(),
    }
  }

  async updateExternalMcp(rawPatch: unknown): Promise<{
    action: 'updateExternalMcp'
    builtin: TBuiltin | null
    external: WireExternalMcpStatus | null
    settings: ExternalMcpSettings
    canEdit: boolean
    cli: WireCliAgentsCommand | null
    cliSettings: CliAgentsSettings
    canEditCli: boolean
  }> {
    this.requireLocalOrRemoteAdmin()
    const patch = parseExternalMcpPatch(rawPatch)
    if (!this.canEditExternalMcp()) {
      throw new PreviewError('operation_restricted')
    }

    let nextSettings: ExternalMcpSettings
    if (this.remoteAdmin) {
      const updated = await this.remoteAdmin.updateSettings({
        mcp: { kettu: { external: patch } },
      })
      if (updated?.mcp?.kettu?.external) {
        nextSettings = resolveExternalMcpSettings(updated.mcp.kettu.external)
      } else {
        const current = await this.resolveExternalSettings(null)
        nextSettings = resolveExternalMcpSettings({ ...current, ...patch })
      }
    } else {
      let validated: SettingsPatch
      try {
        validated = validateSettingsPatch({ mcp: { kettu: { external: patch } } })
      } catch {
        throw new PreviewError('invalid_request')
      }
      await this.settings!.mutate((current) => mergeSettings(current, validated))
      nextSettings = resolveExternalMcpSettings(this.settings!.snapshot().mcp?.kettu?.external)
    }

    const status = await this.readSyncedMcpStatus(nextSettings)
    return {
      action: 'updateExternalMcp',
      builtin: this.helpers.projectBuiltinMcp(status),
      external: projectExternalMcpStatus(status?.external),
      settings: nextSettings,
      canEdit: true,
      cli: this.projectHostCli(status),
      cliSettings: this.resolveCliSettings(),
      canEditCli: this.canEditCliAgents(),
    }
  }

  async updateCliAgents(rawPatch: unknown): Promise<{
    action: 'updateCliAgents'
    builtin: TBuiltin | null
    external: WireExternalMcpStatus | null
    settings: ExternalMcpSettings
    canEdit: boolean
    cli: WireCliAgentsCommand | null
    cliSettings: CliAgentsSettings
    canEditCli: boolean
  }> {
    if (this.closing) throw new PreviewError('request_failed')
    if (this.remoteAdmin) throw new PreviewError('operation_restricted')
    this.requireLocalProfile()
    const patch = parseCliAgentsPatch(rawPatch)
    if (!this.canEditCliAgents()) {
      throw new PreviewError('operation_restricted')
    }

    let validated: SettingsPatch
    try {
      validated = validateSettingsPatch({ cli: { agents: { enabled: patch.enabled } } })
    } catch {
      throw new PreviewError('invalid_request')
    }
    await this.settings!.mutate((current) => mergeSettings(current, validated))
    const cliSettings = this.resolveCliSettings()
    const status = await this.ctx.port.request('mcp.status', undefined).catch(() => null)
    const settings = await this.resolveExternalSettings(status)
    return {
      action: 'updateCliAgents',
      builtin: this.helpers.projectBuiltinMcp(status),
      external: projectExternalMcpStatus(status?.external),
      settings,
      canEdit: this.canEditExternalMcp(),
      cli: this.projectHostCli(status),
      cliSettings,
      canEditCli: true,
    }
  }

  async rotateExternalToken(): Promise<{
    action: 'rotateExternalToken'
    builtin: TBuiltin
    external: WireExternalMcpStatus | null
    settings: ExternalMcpSettings
    canEdit: boolean
    cli: WireCliAgentsCommand | null
    cliSettings: CliAgentsSettings
    canEditCli: boolean
  }> {
    this.requireLocalOrRemoteAdmin()
    const status = await this.ctx.port.request('mcp.rotateExternalToken', undefined)
    const builtin = this.helpers.projectBuiltinMcp(status)
    if (!builtin) {
      throw new PreviewError('request_failed')
    }
    const settings = await this.resolveExternalSettings(status)
    return {
      action: 'rotateExternalToken',
      builtin,
      external: projectExternalMcpStatus(status?.external),
      settings,
      canEdit: this.canEditExternalMcp(),
      cli: this.projectHostCli(status),
      cliSettings: this.resolveCliSettings(),
      canEditCli: this.canEditCliAgents(),
    }
  }

  async loadMcpDiscoveryNotice(): Promise<
    { action: 'mcpDiscoveryNotice' } & WireMcpDiscoveryNotice
  > {
    this.requireLocalOrRemoteAdmin()
    const discovery: McpDiscovery = await this.ctx.port.request('market.discoverMcp', undefined)
    const servers = Array.isArray(discovery?.servers) ? discovery.servers : []
    const errors = Array.isArray(discovery?.errors) ? discovery.errors : []
    const newCount = servers.filter((row) => row?.isNew === true).length
    const notice = isSafeMcpNoticeId(discovery?.notice) && newCount > 0 ? discovery.notice : null
    return {
      action: 'mcpDiscoveryNotice',
      notice,
      newCount,
      totalCount: servers.length,
      errorCount: errors.length,
    }
  }

  async dismissMcpNotice(noticeId: string): Promise<{
    action: 'dismissMcpNotice'
    id: string
    dismissed: boolean
  }> {
    this.requireLocalOrRemoteAdmin()
    if (!isSafeMcpNoticeId(noticeId)) {
      throw new PreviewError('invalid_request')
    }
    await this.ctx.port.request('market.dismissMcpNotice', { id: noticeId })
    return {
      action: 'dismissMcpNotice',
      id: noticeId,
      dismissed: true,
    }
  }

  close(): void {
    this.closing = true
    for (const finish of [...this.resyncTimers]) {
      finish()
    }
    this.resyncTimers.clear()
    for (const active of this.activeOAuth.values()) {
      this.clearActiveTimer(active)
      active.userCode = null
      void this.ctx.port
        .request('market.cancelConnect', { loginId: active.loginId })
        .catch(() => {})
    }
    this.activeOAuth.clear()
    this.oauthOutcomes.clear()
    this.cancelledLogins.clear()
    this.knownServers.clear()
    this.stagedReviews.clear()
  }
}
