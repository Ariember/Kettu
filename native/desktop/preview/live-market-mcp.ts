// Controlled configured-MCP server management for MarketService.
// Projects read-only instances, current-session state, and full tool diffs without exposing
// local folder paths, raw URLs, commands, args, env vars, secrets, session IDs, or logs.
// Tool diff acceptance uses a Node-only one-shot handle + host-atomic SHA-256 diff digest check.
import { randomBytes } from 'node:crypto'
import type { McpStatus } from '@shared/agent-host'
import type { MarketConnections, MarketKeyState } from '@shared/marketplace'
import type { McpCheck } from '@shared/mcp-discovery'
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
import {
  canonicalJsonString,
  toolDiffDigest,
} from '../../../src/agent-host/mcp-router/tool-diff-digest'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

const DIFF_HANDLE_RE = /^mcpdiff_[0-9a-f]{32}$/
const REVIEW_TTL_MS = 10 * 60_000
const MAX_STAGED_REVIEWS = 32
const MAX_INSTANCES = 32
const MAX_DIFF_ITEMS = 40
const MAX_DIFF_DESC_CHARS = 800
const MAX_DIFF_SCHEMA_CHARS = 2_400
const MAX_TOOL_NAME_CHARS = 128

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
}

export function isDiffReviewHandle(value: unknown): value is string {
  return typeof value === 'string' && DIFF_HANDLE_RE.test(value)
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

function formatSchema(schema: unknown): { text: string; truncated: boolean } {
  let raw: string
  try {
    raw = canonicalJsonString(schema ?? {}, 2)
  } catch {
    return { text: '', truncated: true }
  }
  const clean = raw
    .replace(/\r\n?/g, '\n')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ''))
  const stripped = clean !== raw.replace(/\r\n?/g, '\n')
  if (clean.length > MAX_DIFF_SCHEMA_CHARS) {
    return { text: `${clean.slice(0, MAX_DIFF_SCHEMA_CHARS - 1)}…`, truncated: true }
  }
  return { text: clean, truncated: stripped }
}

function settled<T>(result: PromiseSettledResult<T>): { value: T | null; ok: boolean } {
  return result.status === 'fulfilled'
    ? { value: result.value, ok: true }
    : { value: null, ok: false }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

export class MarketMcpLifecycle<TStatus, TTool, TBuiltin> {
  private readonly knownServers = new Set<string>()
  private readonly stagedReviews = new Map<string, StagedDiffReview>()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly helpers: McpLifecycleHelpers<TStatus, TTool, TBuiltin>,
  ) {}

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
    for (const inst of raw.slice(0, MAX_INSTANCES)) {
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

  private projectToolDiffs(rawDiffs: readonly McpToolDiff[]): {
    diffs: WireMcpToolDiff[]
    pendingNames: string[]
    truncated: boolean
  } {
    let anyTruncated = rawDiffs.length > MAX_DIFF_ITEMS
    const diffs: WireMcpToolDiff[] = []
    const pendingNames: string[] = []
    const seen = new Set<string>()

    for (const entry of rawDiffs.slice(0, MAX_DIFF_ITEMS)) {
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
      const beforeDescTrunc = rawBeforeDesc !== null && rawBeforeDesc.length > MAX_DIFF_DESC_CHARS
      const afterDescTrunc = rawAfterDesc !== null && rawAfterDesc.length > MAX_DIFF_DESC_CHARS
      const beforeDescription =
        rawBeforeDesc === null
          ? null
          : this.helpers.sanitizeMultilineText(rawBeforeDesc, MAX_DIFF_DESC_CHARS)
      const afterDescription =
        rawAfterDesc === null
          ? null
          : this.helpers.sanitizeMultilineText(rawAfterDesc, MAX_DIFF_DESC_CHARS)

      const beforeSchemaFmt = entry.before ? formatSchema(entry.before.inputSchema) : null
      const afterSchemaFmt = entry.after ? formatSchema(entry.after.inputSchema) : null
      const itemTruncated =
        beforeDescTrunc ||
        afterDescTrunc ||
        Boolean(beforeSchemaFmt?.truncated) ||
        Boolean(afterSchemaFmt?.truncated)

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
    maxDetailTools: number,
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

    const tools = Array.isArray(matched.tools)
      ? matched.tools
          .slice(0, maxDetailTools)
          .map((tool) => this.helpers.projectMcpTool(tool))
          .filter((tool): tool is TTool => tool !== null)
      : null

    const changes = matched.changes ?? toolChanges.find((c) => c.serverId === serverId) ?? null
    const safeNames = (arr: readonly string[] | undefined) =>
      (Array.isArray(arr) ? arr : [])
        .slice(0, 64)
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
          const projected = this.projectToolDiffs(rawDiffs)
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
    maxDetailTools: number,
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

    const detail = await this.loadMcpDetail(rowId, serverId, maxDetailTools)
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

  async retryBuiltinMcp(): Promise<{
    action: 'retryBuiltinMcp'
    builtin: TBuiltin
  }> {
    const status = await this.ctx.port.request('mcp.retry', undefined)
    const builtin = this.helpers.projectBuiltinMcp(status)
    if (!builtin) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'retryBuiltinMcp',
      builtin,
    }
  }

  close(): void {
    this.knownServers.clear()
    this.stagedReviews.clear()
  }
}
