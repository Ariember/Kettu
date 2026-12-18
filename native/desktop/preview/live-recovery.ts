// Live recovery service for GPUI --live mode. Projects SessionView.interrupted
// through a strict whitelist and guards sessions.resumeInterrupted /
// sessions.dismissInterrupted with row-binding, snapshot-match, and explicit
// confirmation checks.
import type { HostEvent } from '@shared/agent-host'
import { PortRequestError } from '@shared/port-rpc'
import type { SessionInterruptedReason, SessionView } from '@shared/thread'
import {
  isReturnedDraftAction,
  ReturnedDraftsController,
  type ReturnedRecoveryResult,
} from './live-recovery-drafts'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export type {
  ReturnedDraftKind,
  ReturnedScope,
  WireReturnedChangedEvent,
  WireReturnedDismissResult,
  WireReturnedDraft,
  WireReturnedPreviewResult,
} from './live-recovery-drafts'

const VERSION_PATTERN = /^[0-9A-Za-z._+-]{1,32}$/
const MAX_U32 = 0xffff_ffff

const VALID_REASONS = new Set<SessionInterruptedReason>(['update', 'restart', 'crash'])
const RESUME_KEYS = new Set(['action', 'at', 'reason', 'confirmed'])
const DISMISS_KEYS = new Set(['action', 'at', 'reason'])

export type InterruptionReason = SessionInterruptedReason

export interface WireInterruption {
  at: number
  reason: InterruptionReason
  waitingForUser: boolean
  waitingBackground: boolean
  fromVersion?: string
}

export interface WireRecoveryResumeResult {
  action: 'resume'
  at: number
  resumed: boolean
  alreadyCleared: boolean
}

export interface WireRecoveryDismissResult {
  action: 'dismiss'
  at: number
  dismissed: boolean
  alreadyCleared: boolean
}

export type WireRecoveryResult =
  WireRecoveryResumeResult | WireRecoveryDismissResult | ReturnedRecoveryResult

type ParsedRequest =
  | { action: 'resume'; at: number; reason: InterruptionReason }
  | { action: 'dismiss'; at: number; reason: InterruptionReason }

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (isPortRequestErrorLike(error) && Object.hasOwn(HOST_ERROR_CODES, error.code)) {
    return HOST_ERROR_CODES[error.code]!
  }
  return toSafeErrorCode(error, fallback)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isReason(value: unknown): value is InterruptionReason {
  return typeof value === 'string' && VALID_REASONS.has(value as InterruptionReason)
}

function isValidTimestamp(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function isRecoverableOrigin(origin: SessionView['origin'] | undefined): boolean {
  return origin === undefined || origin === 'user' || origin === 'bot_main'
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseRequestToken(token: number): number {
  if (typeof token !== 'number' || !Number.isSafeInteger(token) || token < 1 || token > MAX_U32) {
    throw new PreviewError('invalid_token')
  }
  return token
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  if (action !== 'resume' && action !== 'dismiss') {
    throw new PreviewError('invalid_request')
  }
  checkAllowedKeys(data, action === 'resume' ? RESUME_KEYS : DISMISS_KEYS)
  if (!isValidTimestamp(data.at) || !isReason(data.reason)) {
    throw new PreviewError('invalid_request')
  }
  if (action === 'resume') {
    if (data.confirmed !== true) {
      throw new PreviewError('operation_restricted')
    }
    return { action: 'resume', at: data.at, reason: data.reason }
  }
  return { action: 'dismiss', at: data.at, reason: data.reason }
}

/**
 * Projects `SessionView.interrupted` into a credential-free wire payload.
 * Returns `null` when absent, malformed, or belonging to a non-recoverable origin.
 */
export function projectInterruption(session: SessionView): WireInterruption | null {
  if (!isRecord(session)) return null
  if (!isRecoverableOrigin(session.origin)) return null
  if (session.parentId != null) return null

  const interrupted = session.interrupted
  if (!isRecord(interrupted)) return null
  if (!isValidTimestamp(interrupted.at) || !isReason(interrupted.reason)) return null

  const fromVersion =
    typeof interrupted.fromVersion === 'string' && VERSION_PATTERN.test(interrupted.fromVersion)
      ? interrupted.fromVersion
      : undefined

  return {
    at: interrupted.at,
    reason: interrupted.reason,
    waitingForUser: interrupted.waitingForUser === true,
    waitingBackground: interrupted.waitingBackground === true,
    ...(fromVersion !== undefined ? { fromVersion } : {}),
  }
}

export class RecoveryService {
  private readonly inFlight = new Set<string>()
  private readonly returned: ReturnedDraftsController
  private closed = false

  constructor(private readonly context: ServiceContext) {
    this.returned = new ReturnedDraftsController(context)
  }

  async handle(id: number, token: number, data: unknown): Promise<WireRecoveryResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseRequestToken(token)
    if (isReturnedDraftAction(data)) {
      return await this.returned.handle(rowId, data)
    }
    const request = parseRequest(data)

    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }

    const summary = this.context.sessionDirectory.get(sessionId)
    if (summary) {
      if (summary.archivedAt != null) throw new PreviewError('session_closed')
      if (summary.child) throw new PreviewError('operation_restricted')
      if (
        request.action === 'resume' &&
        (summary.worktree?.state === 'gone' || summary.worktree?.state === 'removed')
      ) {
        throw new PreviewError('operation_restricted')
      }
    }

    if (typeof this.context.recoverySession !== 'function') {
      throw new PreviewError('session_not_started')
    }
    const view = this.context.recoverySession(rowId)
    if (!view) {
      throw new PreviewError('session_not_started')
    }
    if (view.id !== sessionId) {
      throw new PreviewError('conflict')
    }
    if (!isRecoverableOrigin(view.origin) || view.parentId != null) {
      throw new PreviewError('operation_restricted')
    }

    const current = projectInterruption(view)
    if (!current) {
      if (request.action === 'resume') {
        return { action: 'resume', at: request.at, resumed: false, alreadyCleared: true }
      }
      return { action: 'dismiss', at: request.at, dismissed: false, alreadyCleared: true }
    }
    if (current.at !== request.at || current.reason !== request.reason) {
      throw new PreviewError('conflict')
    }
    if (
      request.action === 'resume' &&
      (view.status === 'running' ||
        view.status === 'starting' ||
        view.status === 'awaiting_permission')
    ) {
      throw new PreviewError('session_busy')
    }

    if (this.inFlight.has(sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.inFlight.add(sessionId)
    try {
      if (request.action === 'resume') {
        const result = await this.context.port.request('sessions.resumeInterrupted', { sessionId })
        const resumed = isRecord(result) && result.resumed === true
        return {
          action: 'resume',
          at: request.at,
          resumed,
          alreadyCleared: false,
        }
      }
      await this.context.port.request('sessions.dismissInterrupted', { sessionId })
      return {
        action: 'dismiss',
        at: request.at,
        dismissed: true,
        alreadyCleared: false,
      }
    } catch (error: unknown) {
      throw new PreviewError(
        mapHostError(error, request.action === 'resume' ? 'resume_failed' : 'request_failed'),
      )
    } finally {
      this.inFlight.delete(sessionId)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    this.returned.receive(event)
  }

  async close(): Promise<void> {
    this.closed = true
    this.inFlight.clear()
    this.returned.close()
  }
}
