// Read-only session-scoped search (`sessions.find`) and stored outline (`sessions.outline`)
// projections for GPUI --live mode. Strictly resolves the bound row session inside Node,
// maps host entry IDs to opaque SHA-256 anchors, redacts sensitive text, and never triggers
// `sessions.outlineTitles` or any model/network generation.
import type { OutlineEntry, SessionFindMatch } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import { PortRequestError } from '@shared/port-rpc'
import { longEnough, queryWords } from '@shared/search-fold'
import type { ServiceContext } from './live-services'
import {
  messageAnchor,
  parseEntryId,
  parseU32,
  PreviewError,
  toSafeErrorCode,
  type SafeErrorCode,
} from './protocol'

const MAX_U32 = 0xffff_ffff
export const SESSION_QUERY_UNITS = 200
export const MAX_SESSION_FIND_MATCHES = 500
export const MAX_OUTLINE_ENTRIES = 1_000
export const MAX_OUTLINE_TEXT_UNITS = 200
export const MAX_OUTLINE_TITLE_UNITS = 160
export const MAX_OUTLINE_BODY_UNITS = 600

export interface WireSessionFindMatch {
  anchor: string
  role: 'user' | 'agent'
  occurrences?: number
}

export interface WireSessionFindResponse {
  action: 'sessionFind'
  matches: WireSessionFindMatch[]
  capped: boolean
  indexing: boolean
}

export interface WireSessionOutlineEntry {
  anchor: string
  text: string
  title: string | null
  body?: string
  at?: number
}

export interface WireSessionOutlineResponse {
  action: 'sessionOutline'
  entries: WireSessionOutlineEntry[]
  truncated: boolean
}

export type SessionSearchRequest =
  { action: 'sessionFind'; query: string } | { action: 'sessionOutline' }

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  unknown_method: 'unsupported_op',
  not_found: 'not_found',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  busy: 'session_busy',
  invalid_params: 'invalid_request',
  auth_required: 'auth_required',
  agent_unavailable: 'agent_unavailable',
  conflict: 'conflict',
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value)
}

function isPreviewErrorLike(error: unknown): error is { code: SafeErrorCode } {
  if (error instanceof PreviewError) return true
  return (
    error instanceof Error &&
    error.name === 'PreviewError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapHostError(error: unknown): PreviewError {
  if (isPreviewErrorLike(error)) return new PreviewError(error.code)
  if (isPortRequestErrorLike(error) && Object.hasOwn(HOST_ERROR_CODES, error.code)) {
    return new PreviewError(HOST_ERROR_CODES[error.code]!)
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function isFakeAgent(agentId: unknown): boolean {
  if (typeof agentId !== 'string') return false
  if (agentId === 'fake' || agentId.startsWith('fake~')) return true
  return isAgentId(agentId) && harnessOf(agentId) === 'fake-agent'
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

function safeLine(value: string): string {
  return redactLogText(value)
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/[\s\p{Cc}\u202a-\u202e\u2066-\u2069]+/gu, ' ')
    .trim()
}

function clipLine(text: string, maxUnits: number): string {
  return text.length <= maxUnits
    ? text
    : text.slice(0, maxUnits - 1).replace(/[\ud800-\udbff]$/, '') + '…'
}

function safeEntryId(value: unknown): string | null {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) return null
  return id
}

export function parseSessionSearchRequest(
  data: Record<string, unknown>,
): SessionSearchRequest | null {
  if (data.action === 'sessionFind') {
    if (Object.keys(data).some((key) => key !== 'action' && key !== 'query')) {
      throw new PreviewError('unexpected_field')
    }
    if (typeof data.query !== 'string') throw new PreviewError('invalid_request')
    if (data.query.length > SESSION_QUERY_UNITS) throw new PreviewError('text_too_long')
    if (/[\p{Cc}\ud800-\udfff]/u.test(data.query)) throw new PreviewError('invalid_request')
    const query = data.query.trim()
    if (!longEnough(queryWords(query))) throw new PreviewError('invalid_request')
    return { action: 'sessionFind', query }
  }
  if (data.action === 'sessionOutline') {
    if (Object.keys(data).some((key) => key !== 'action')) {
      throw new PreviewError('unexpected_field')
    }
    return { action: 'sessionOutline' }
  }
  return null
}

function resolveBoundSession(ctx: ServiceContext, rowId: number): string {
  const sessionId = ctx.session(rowId)
  if (typeof sessionId !== 'string' || !sessionId || !safeEntryId(sessionId)) {
    throw new PreviewError('session_not_started')
  }
  if (!ctx.listed(sessionId)) {
    throw new PreviewError('session_closed')
  }
  if (ctx.sessionDirectory) {
    const summary = ctx.sessionDirectory.get(sessionId)
    if (!summary || summary.archivedAt != null) {
      throw new PreviewError('session_closed')
    }
    if (isFakeAgent(summary.agentId)) {
      throw new PreviewError('operation_restricted')
    }
  }
  if (typeof ctx.recoverySession === 'function') {
    const view = ctx.recoverySession(rowId)
    if (view) {
      if (view.id !== sessionId) throw new PreviewError('conflict')
      if (view.origin === 'subagent' || isFakeAgent(view.agentId)) {
        throw new PreviewError('operation_restricted')
      }
    }
  }
  return sessionId
}

function verifyStillBound(
  ctx: ServiceContext,
  rowId: number,
  expectedSessionId: string,
  isClosing: () => boolean,
): void {
  if (isClosing()) throw new PreviewError('request_failed')
  let current: string
  try {
    current = ctx.session(rowId)
  } catch {
    throw new PreviewError('conflict')
  }
  if (current !== expectedSessionId) throw new PreviewError('conflict')
  if (!ctx.listed(expectedSessionId)) throw new PreviewError('session_closed')
  if (ctx.sessionDirectory) {
    const summary = ctx.sessionDirectory.get(expectedSessionId)
    if (!summary || summary.archivedAt != null) {
      throw new PreviewError('session_closed')
    }
  }
  if (typeof ctx.recoverySession === 'function') {
    const view = ctx.recoverySession(rowId)
    if (view && view.id !== expectedSessionId) throw new PreviewError('conflict')
  }
}

function projectFindMatch(raw: unknown, sessionId: string): WireSessionFindMatch {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const match = raw as Partial<SessionFindMatch>
  const entryId = safeEntryId(match.entryId)
  if (!entryId || (match.role !== 'user' && match.role !== 'agent')) {
    throw new PreviewError('request_failed')
  }
  let occurrences: number | undefined
  if (match.occurrences !== undefined) {
    const parsed = parseU32(match.occurrences)
    if (parsed === undefined || parsed === 0) throw new PreviewError('request_failed')
    occurrences = parsed
  }
  return {
    anchor: messageAnchor(sessionId, entryId),
    role: match.role,
    ...(occurrences !== undefined ? { occurrences } : {}),
  }
}

function projectOutlineEntry(raw: unknown, sessionId: string): WireSessionOutlineEntry {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const entry = raw as Partial<OutlineEntry>
  const entryId = safeEntryId(entry.entryId)
  if (
    !entryId ||
    typeof entry.text !== 'string' ||
    (entry.title !== null && typeof entry.title !== 'string') ||
    (entry.body !== undefined && typeof entry.body !== 'string')
  ) {
    throw new PreviewError('request_failed')
  }
  // For a single-line prompt the host often returns the same text twice.
  const line = safeLine(entry.text)
  const text = clipLine(line, MAX_OUTLINE_TEXT_UNITS)
  const title =
    entry.title === null ? null : clipLine(safeLine(entry.title), MAX_OUTLINE_TITLE_UNITS) || null
  const body =
    entry.body === undefined
      ? ''
      : clipLine(entry.body === entry.text ? line : safeLine(entry.body), MAX_OUTLINE_BODY_UNITS)
  const at = entry.at
  return {
    anchor: messageAnchor(sessionId, entryId),
    text,
    title,
    ...(body && body !== text ? { body } : {}),
    ...(typeof at === 'number' && Number.isSafeInteger(at) && at >= 0 ? { at } : {}),
  }
}

export async function handleSessionSearch(
  ctx: ServiceContext,
  id: number,
  token: number,
  req: SessionSearchRequest,
  isClosing: () => boolean,
): Promise<WireSessionFindResponse | WireSessionOutlineResponse> {
  const rowId = parseRowId(id)
  parseToken(token)
  const sessionId = resolveBoundSession(ctx, rowId)

  if (req.action === 'sessionFind') {
    let result: { matches: SessionFindMatch[]; capped: boolean; indexing?: unknown }
    try {
      result = await ctx.port.request('sessions.find', { sessionId, query: req.query })
    } catch (error: unknown) {
      throw mapHostError(error)
    }
    verifyStillBound(ctx, rowId, sessionId, isClosing)
    if (!isRecord(result) || !Array.isArray(result.matches) || typeof result.capped !== 'boolean') {
      throw new PreviewError('request_failed')
    }
    const matches: WireSessionFindMatch[] = []
    const seen = new Set<string>()
    let capped = result.capped
    for (const raw of result.matches) {
      const projected = projectFindMatch(raw, sessionId)
      if (seen.has(projected.anchor)) continue
      if (matches.length === MAX_SESSION_FIND_MATCHES) {
        capped = true
        break
      }
      seen.add(projected.anchor)
      matches.push(projected)
    }
    return {
      action: 'sessionFind',
      matches,
      capped,
      indexing: result.indexing != null,
    }
  }

  let result: { entries: OutlineEntry[] }
  try {
    result = await ctx.port.request('sessions.outline', { sessionId })
  } catch (error: unknown) {
    throw mapHostError(error)
  }
  verifyStillBound(ctx, rowId, sessionId, isClosing)
  if (!isRecord(result) || !Array.isArray(result.entries)) {
    throw new PreviewError('request_failed')
  }
  const entries: WireSessionOutlineEntry[] = []
  const seen = new Set<string>()
  let truncated = false
  for (const raw of result.entries) {
    const projected = projectOutlineEntry(raw, sessionId)
    if (seen.has(projected.anchor)) continue
    if (entries.length === MAX_OUTLINE_ENTRIES) {
      truncated = true
      break
    }
    seen.add(projected.anchor)
    entries.push(projected)
  }
  return {
    action: 'sessionOutline',
    entries,
    truncated,
  }
}
