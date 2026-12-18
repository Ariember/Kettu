// Live side-agents service for GPUI --live mode. Connects real `sessions.sideAgents`
// and `sessions.sideSteer` for the active bound user session only, with strict
// whitelist projection, row/session binding checks, and queue ownership re-verification.
import type { HostEvent, SideChatAgent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import { PortRequestError } from '@shared/port-rpc'
import type { SessionView } from '@shared/thread'
import type { ServiceContext } from './live-services'
import { parseU32, PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import { canReadSession, sideIdentifier } from './side'

const MAX_U32 = 0xffff_ffff
const MAX_SIDE_AGENTS = 64
const MAX_AGENT_NAME_CHARS = 120

const LIST_KEYS = new Set(['action'])
const STEER_KEYS = new Set(['action', 'entry'])

// eslint-disable-next-line no-control-regex
const CONTROL_RE = /[\x00-\x1f\x7f]/g

export interface WireSideAgent {
  agentId: string
  name: string
}

export interface WireSideAgentsList {
  action: 'list'
  ownAgentId: string
  agents: WireSideAgent[]
}

export interface WireSideSteerResult {
  action: 'steer'
  entry: string
  outcome: 'steered' | 'queued'
}

export type WireSideagentsResponse = WireSideAgentsList | WireSideSteerResult

type ParsedRequest = { action: 'list' } | { action: 'steer'; entry: string }

interface BoundSideAgents {
  sessionId: string
  ownAgentId: string
  agents: WireSideAgent[]
}

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  conflict: 'conflict',
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapHostError(error: unknown, fallback: SafeErrorCode): PreviewError {
  if (error instanceof PreviewError) return error
  if (isPortRequestErrorLike(error) && Object.hasOwn(HOST_ERROR_CODES, error.code)) {
    return new PreviewError(HOST_ERROR_CODES[error.code]!)
  }
  return new PreviewError(toSafeErrorCode(error, fallback))
}

function assertKeys(raw: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(raw)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseToken(token: number): number {
  const parsed = parseU32(token)
  if (parsed === undefined || parsed === 0) throw new PreviewError('invalid_token')
  return parsed
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  switch (data.action) {
    case 'list':
      assertKeys(data, LIST_KEYS)
      return { action: 'list' }
    case 'steer':
      assertKeys(data, STEER_KEYS)
      if (!sideIdentifier(data.entry)) throw new PreviewError('invalid_entry')
      return { action: 'steer', entry: data.entry }
    default:
      throw new PreviewError('invalid_request')
  }
}

function sanitizeAgentName(raw: unknown, fallback: string): string {
  if (typeof raw !== 'string') return fallback
  const cleaned = redactLogText(raw)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(CONTROL_RE, '')
    .replace(/\s+/g, ' ')
    .trim()
  if (!cleaned) return fallback
  if (cleaned.length <= MAX_AGENT_NAME_CHARS) return cleaned
  return cleaned.slice(0, MAX_AGENT_NAME_CHARS - 1).replace(/[\ud800-\udbff]$/, '') + '…'
}

export function projectSideAgents(
  rawAgents: readonly SideChatAgent[] | undefined,
  ownAgentId: string,
): WireSideAgent[] {
  if (!Array.isArray(rawAgents)) throw new PreviewError('request_failed')
  const seen = new Set<string>()
  const projected: WireSideAgent[] = []
  for (const item of rawAgents) {
    if (!isRecord(item)) continue
    const agentId = item.agentId
    if (
      typeof agentId !== 'string' ||
      !isAgentId(agentId) ||
      harnessOf(agentId) === 'fake-agent' ||
      agentId === ownAgentId ||
      seen.has(agentId)
    ) {
      continue
    }
    seen.add(agentId)
    projected.push({
      agentId,
      name: sanitizeAgentName(item.name, agentId),
    })
    if (projected.length >= MAX_SIDE_AGENTS) break
  }
  return projected
}

export class SideagentsService {
  private readonly bound = new Map<number, BoundSideAgents>()
  private readonly steering = new Set<string>()
  private closed = false

  constructor(private readonly context: ServiceContext) {}

  async handle(id: number, token: number, data: unknown): Promise<WireSideagentsResponse> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseToken(token)
    const request = parseRequest(data)
    switch (request.action) {
      case 'list':
        return this.listAgents(rowId)
      case 'steer':
        return this.steerEntry(rowId, request.entry)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'session.removed') {
      for (const [rowId, entry] of [...this.bound.entries()]) {
        if (entry.sessionId !== event.sessionId) continue
        this.bound.delete(rowId)
        this.context.emit(rowId, { event: 'invalidated' })
      }
      return
    }
    if (event.type === 'session.summary') {
      if (event.summary.archivedAt == null) return
      for (const [rowId, entry] of [...this.bound.entries()]) {
        if (entry.sessionId !== event.summary.id) continue
        this.bound.delete(rowId)
        this.context.emit(rowId, { event: 'invalidated' })
      }
      return
    }
    if (event.type === 'agent.status' || event.type === 'agent.removed') {
      for (const [rowId] of [...this.bound.entries()]) {
        this.context.emit(rowId, { event: 'agentsChanged' })
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.bound.clear()
    this.steering.clear()
  }

  private resolveBoundSession(rowId: number): { sessionId: string; ownAgentId: string } {
    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    const summary = this.context.sessionDirectory.get(sessionId)
    if (!summary || summary.archivedAt != null) {
      throw new PreviewError('session_closed')
    }
    if (summary.child) {
      throw new PreviewError('operation_restricted')
    }
    if (!isAgentId(summary.agentId) || harnessOf(summary.agentId) === 'fake-agent') {
      throw new PreviewError('operation_restricted')
    }
    return { sessionId, ownAgentId: summary.agentId }
  }

  private verifyStillBound(rowId: number, sessionId: string): void {
    if (this.closed) throw new PreviewError('request_failed')
    if (this.context.session(rowId) !== sessionId || !this.context.listed(sessionId)) {
      this.bound.delete(rowId)
      throw new PreviewError('conflict')
    }
    const summary = this.context.sessionDirectory.get(sessionId)
    if (!summary || summary.archivedAt != null) {
      this.bound.delete(rowId)
      throw new PreviewError('session_closed')
    }
  }

  private async listAgents(rowId: number): Promise<WireSideAgentsList> {
    const { sessionId, ownAgentId } = this.resolveBoundSession(rowId)
    let raw: { agents: SideChatAgent[] }
    try {
      raw = await this.context.port.request('sessions.sideAgents', { sessionId })
    } catch (error: unknown) {
      throw mapHostError(error, 'request_failed')
    }
    this.verifyStillBound(rowId, sessionId)
    if (!isRecord(raw) || !Array.isArray(raw.agents)) {
      throw new PreviewError('request_failed')
    }
    const agents = projectSideAgents(raw.agents, ownAgentId)
    this.bound.set(rowId, { sessionId, ownAgentId, agents })
    return { action: 'list', ownAgentId, agents }
  }

  private verifyReplicaQueueItem(rowId: number, sessionId: string, entry: string): void {
    if (typeof this.context.recoverySession !== 'function') return
    const view: SessionView | undefined = this.context.recoverySession(rowId)
    if (!view) throw new PreviewError('session_not_started')
    if (view.id !== sessionId) throw new PreviewError('conflict')
    if (!canReadSession(view, true)) throw new PreviewError('operation_restricted')
    const side = view.sideChat
    if (!side || !Array.isArray(side.queue)) throw new PreviewError('conflict')
    const queued = side.queue.find((item) => item.id === entry)
    if (!queued) throw new PreviewError('conflict')
    if (
      queued.agentId != null &&
      (!isAgentId(queued.agentId) || harnessOf(queued.agentId) === 'fake-agent')
    ) {
      throw new PreviewError('operation_restricted')
    }
  }

  private async steerEntry(rowId: number, entry: string): Promise<WireSideSteerResult> {
    const { sessionId } = this.resolveBoundSession(rowId)
    this.verifyReplicaQueueItem(rowId, sessionId, entry)
    if (this.steering.has(sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.steering.add(sessionId)
    try {
      const raw = await this.context.port.request('sessions.sideSteer', {
        sessionId,
        itemId: entry,
      })
      this.verifyStillBound(rowId, sessionId)
      if (!isRecord(raw) || (raw.outcome !== 'steered' && raw.outcome !== 'queued')) {
        throw new PreviewError('request_failed')
      }
      return { action: 'steer', entry, outcome: raw.outcome }
    } catch (error: unknown) {
      throw mapHostError(error, 'request_failed')
    } finally {
      this.steering.delete(sessionId)
    }
  }
}
