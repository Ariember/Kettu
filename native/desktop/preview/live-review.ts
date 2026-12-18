// Live review service for GPUI --live mode. Re-validates displayed thread review cards
// via anchor lookup, digest verification, and explicit decision whitelisting before
// calling strictly typed host RPCs.
import { ARTIFACT_ID } from '@shared/artifacts'
import { PortRequestError } from '@shared/port-rpc'
import type { ThreadEntry } from '@shared/thread'
import type { ServiceContext } from './live-services'
import { parseEntryId, PreviewError, toSafeErrorCode } from './protocol'
import { projectReviewEntry, type WireReviewDecision } from './review-entries'

type ReviewServiceContext = ServiceContext & {
  reviewEntry?(id: number, anchor: string): ThreadEntry | undefined
}

const DECIDE_KEYS = new Set(['action', 'anchor', 'decision', 'digest', 'confirmed'])
const HEX_64_RE = /^[a-f0-9]{64}$/

const VALID_DECISIONS = new Set<WireReviewDecision>([
  'change',
  'keep',
  'remember',
  'skip',
  'confirm',
  'decline',
  'use',
  'all',
  'undo',
  'open',
])

export interface WireReviewResult {
  ok: true
  anchor: string
  decision: WireReviewDecision
  digest: string
  openArtifactId?: string
}

interface ParsedDecideRequest {
  action: 'decide'
  anchor: string
  decision: WireReviewDecision
  digest: string
  confirmed: boolean
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function parseHex64(value: unknown): string {
  if (typeof value !== 'string' || !HEX_64_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseDecision(value: unknown): WireReviewDecision {
  if (typeof value !== 'string' || !VALID_DECISIONS.has(value as WireReviewDecision)) {
    throw new PreviewError('invalid_request')
  }
  return value as WireReviewDecision
}

function parseRequest(data: unknown): ParsedDecideRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(data)) {
    if (!DECIDE_KEYS.has(key)) throw new PreviewError('unexpected_field')
  }
  if (data.action !== 'decide') throw new PreviewError('unsupported_op')
  const anchor = parseHex64(data.anchor)
  const digest = parseHex64(data.digest)
  const decision = parseDecision(data.decision)
  if (data.confirmed !== undefined && typeof data.confirmed !== 'boolean') {
    throw new PreviewError('invalid_request')
  }
  return {
    action: 'decide',
    anchor,
    decision,
    digest,
    confirmed: data.confirmed === true,
  }
}

function isPortRequestErrorLike(error: unknown): error is { code: string; data?: unknown } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function classifyHostError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  if (isPortRequestErrorLike(error)) {
    const reason =
      typeof error.data === 'object' && error.data !== null && 'reason' in error.data
        ? (error.data as { reason?: unknown }).reason
        : undefined
    if (error.code === 'conflict') {
      return new PreviewError(
        reason === 'already_answered' ? 'permission_already_answered' : 'conflict',
      )
    }
    if (error.code === 'not_found') {
      return new PreviewError(
        reason === 'already_answered' ? 'permission_already_answered' : 'not_found',
      )
    }
    if (error.code === 'invalid_params') return new PreviewError('invalid_request')
    if (error.code === 'busy') return new PreviewError('session_busy')
    if (error.code === 'restricted') return new PreviewError('operation_restricted')
    if (error.code === 'agent_unavailable') return new PreviewError('agent_unavailable')
    if (error.code === 'auth_required') return new PreviewError('auth_required')
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

export class ReviewService {
  private readonly context: ReviewServiceContext
  private closed = false

  constructor(context: ServiceContext) {
    this.context = context as ReviewServiceContext
  }

  async close(): Promise<void> {
    this.closed = true
  }

  async handle(id: number, _token: number, data: unknown): Promise<WireReviewResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const req = parseRequest(data)

    if (typeof this.context.reviewEntry !== 'function') {
      throw new PreviewError('operation_restricted')
    }

    const sessionId = this.context.session(id)
    const entry = this.context.reviewEntry(id, req.anchor)
    if (!entry) throw new PreviewError('not_found')

    const entryId = parseEntryId(entry.id)
    if (!entryId) throw new PreviewError('invalid_entry')

    const projected = projectReviewEntry(entry)
    if (!projected) throw new PreviewError('not_found')

    if (projected.review.digest !== req.digest) {
      throw new PreviewError('conflict')
    }

    const allowedAction = projected.review.actions.find((action) => action.id === req.decision)
    if (!allowedAction) {
      throw new PreviewError('operation_restricted')
    }
    if (allowedAction.confirm && !req.confirmed) {
      throw new PreviewError('operation_restricted')
    }

    try {
      const openArtifactId = await this.dispatch(sessionId, entryId, entry, req.decision)
      return {
        ok: true,
        anchor: req.anchor,
        decision: req.decision,
        digest: req.digest,
        ...(openArtifactId !== undefined ? { openArtifactId } : {}),
      }
    } catch (error: unknown) {
      throw classifyHostError(error)
    }
  }

  private async dispatch(
    sessionId: string,
    entryId: string,
    entry: ThreadEntry,
    decision: WireReviewDecision,
  ): Promise<string | undefined> {
    switch (entry.kind) {
      case 'settings_change':
        if (entry.outcome === null && (decision === 'change' || decision === 'keep')) {
          await this.context.port.request('settings.answerChange', {
            sessionId,
            entryId,
            decision,
          })
          return undefined
        }
        if (
          decision === 'undo' &&
          entry.outcome?.kind === 'changed' &&
          !entry.outcome.undone &&
          !entry.outcome.stale
        ) {
          await this.context.port.request('settings.undoChange', { sessionId, entryId })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'memory':
        if (entry.status === 'proposed' && (decision === 'remember' || decision === 'skip')) {
          await this.context.port.request('sessions.answerMemory', {
            sessionId,
            entryId,
            decision,
          })
          return undefined
        }
        if (decision === 'undo' && entry.status === 'written' && entry.undo !== null) {
          await this.context.port.request('sessions.undoMemory', { sessionId, entryId })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'routine_change':
        if (entry.outcome === null && (decision === 'confirm' || decision === 'decline')) {
          await this.context.port.request('routines.answerChange', {
            sessionId,
            entryId,
            decision,
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'bot_change':
        if (entry.outcome === null && (decision === 'confirm' || decision === 'decline')) {
          await this.context.port.request('bots.answerChange', {
            sessionId,
            entryId,
            decision,
            ...(entry.action === 'delete' && decision === 'confirm' ? { keepSessions: true } : {}),
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'project_mcp':
        if (
          !entry.notice &&
          entry.decision === null &&
          (decision === 'use' || decision === 'all' || decision === 'skip')
        ) {
          await this.context.port.request('sessions.answerProjectMcp', {
            sessionId,
            entryId,
            decision,
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'mcp_change':
        if (entry.outcome === null && (decision === 'confirm' || decision === 'decline')) {
          await this.context.port.request('market.answerMcpChange', {
            sessionId,
            entryId,
            decision,
          })
          return undefined
        }
        if (
          decision === 'undo' &&
          entry.action === 'switch' &&
          entry.outcome?.kind === 'done' &&
          !entry.outcome.undone &&
          !entry.outcome.stale &&
          (entry.restore?.length ?? 0) > 0
        ) {
          await this.context.port.request('market.undoMcpChange', { sessionId, entryId })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'extension_change':
        if (entry.outcome === null && (decision === 'confirm' || decision === 'decline')) {
          await this.context.port.request('market.answerExtensionChange', {
            sessionId,
            entryId,
            decision,
          })
          return undefined
        }
        if (
          decision === 'undo' &&
          entry.outcome?.kind === 'done' &&
          !entry.outcome.undone &&
          !entry.outcome.stale &&
          (entry.restore?.length ?? 0) > 0
        ) {
          await this.context.port.request('market.undoExtensionChange', { sessionId, entryId })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'bot_target_access':
        if (entry.outcome === null && decision === 'decline') {
          await this.context.port.request('sessions.answerBotTargetAccess', {
            sessionId,
            entryId,
            decision: 'decline',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'bot_ssh_access':
        if (entry.outcome === null && decision === 'decline') {
          await this.context.port.request('sessions.answerBotSshAccess', {
            sessionId,
            entryId,
            decision: 'decline',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'artifact':
        if (
          decision === 'open' &&
          entry.action !== 'delete' &&
          typeof entry.artifactId === 'string' &&
          ARTIFACT_ID.test(entry.artifactId)
        ) {
          const versions = await this.context.port.request('artifacts.versions', {
            id: entry.artifactId,
          })
          if (!Array.isArray(versions) || versions.length === 0) {
            throw new PreviewError('not_found')
          }
          return entry.artifactId
        }
        throw new PreviewError('operation_restricted')

      default:
        throw new PreviewError('operation_restricted')
    }
  }
}
