// Live review service for GPUI --live mode. Re-validates displayed thread review cards
// via anchor lookup, digest verification, and explicit decision whitelisting before
// calling strictly typed host RPCs.
import { ARTIFACT_ID } from '@shared/artifacts'
import { GENUI_KEY_PATTERN } from '@shared/genui'
import { PortRequestError } from '@shared/port-rpc'
import type { ThreadEntry } from '@shared/thread'
import type { ServiceContext } from './live-services'
import {
  LiveReviewHtmlManager,
  parseHtmlReviewRequest,
  type LiveReviewHtmlOptions,
  type ParsedHtmlReviewRequest,
  type WireGenUiHtmlAnswerResult,
  type WireGenUiHtmlCancelResult,
  type WireGenUiHtmlOpenResult,
} from './live-review-html'
import { parseEntryId, PreviewError, toSafeErrorCode } from './protocol'
import { parseDecisionNote, parseDecisionOptionId } from './review-decisions'
import {
  projectReviewEntry,
  reviewProjectHelpers,
  type WireReview,
  type WireReviewDecision,
} from './review-entries'
import { previewGenUiDraft, validateAndMergeGenUiState, type WireGenUi } from './review-genui'

type ReviewServiceContext = ServiceContext & {
  reviewEntry?(id: number, anchor: string): ThreadEntry | undefined
}

const DECIDE_KEYS = new Set([
  'action',
  'anchor',
  'decision',
  'digest',
  'confirmed',
  'optionId',
  'note',
  'actionId',
  'state',
])
const PREVIEW_KEYS = new Set(['action', 'anchor', 'digest', 'state'])
const HEX_64_RE = /^[a-f0-9]{64}$/
const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype'])

const VALID_DECISIONS = new Set<WireReviewDecision>([
  'pick',
  'revise',
  'none',
  'save',
  'submit',
  'dismiss',
  'change',
  'keep',
  'remember',
  'skip',
  'confirm',
  'decline',
  'stop',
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

export interface ReviewServiceOptions {
  computer?: Pick<import('./live-desktop-preferences').LocalComputer, 'generation' | 'canApprove'>
  allowLocalHtmlWindow?: boolean
  htmlWindow?: Omit<LiveReviewHtmlOptions, 'allowLocalHtmlWindow'>
}

export type {
  WireGenUiHtmlAnswerResult,
  WireGenUiHtmlCancelResult,
  WireGenUiHtmlOpenResult,
} from './live-review-html'

export interface WireGenUiPreviewResult {
  ok: true
  preview: true
  anchor: string
  digest: string
  genui: WireGenUi
}

interface ParsedDecideRequest {
  action: 'decide'
  anchor: string
  decision: WireReviewDecision
  digest: string
  confirmed: boolean
  optionId?: string
  note?: string
  actionId?: string
  state?: unknown
}

interface ParsedPreviewRequest {
  action: 'preview'
  anchor: string
  digest: string
  state: Record<string, unknown>
}

type ParsedReviewRequest = ParsedDecideRequest | ParsedPreviewRequest | ParsedHtmlReviewRequest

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

function parseRequest(data: unknown): ParsedReviewRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const htmlReq = parseHtmlReviewRequest(data)
  if (htmlReq) return htmlReq
  if (data.action === 'preview') {
    for (const key of Object.keys(data)) {
      if (!PREVIEW_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    if (!isRecord(data.state)) throw new PreviewError('invalid_request')
    return { action: 'preview', anchor, digest, state: data.state }
  }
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

  let optionId: string | undefined
  if (data.optionId !== undefined) {
    if (decision !== 'pick') throw new PreviewError('unexpected_field')
    optionId = parseDecisionOptionId(data.optionId)
    if (!optionId) throw new PreviewError('invalid_request')
  } else if (decision === 'pick') {
    throw new PreviewError('invalid_request')
  }

  let note: string | undefined
  if (data.note !== undefined) {
    if (decision !== 'pick' && decision !== 'revise' && decision !== 'none') {
      throw new PreviewError('unexpected_field')
    }
    const parsedNote = parseDecisionNote(data.note)
    if (parsedNote === undefined) throw new PreviewError('invalid_request')
    if (parsedNote.length > 0) note = parsedNote
  }
  if (decision === 'revise' && !note) {
    throw new PreviewError('empty_text')
  }

  let actionId: string | undefined
  if (data.actionId !== undefined) {
    if (decision !== 'submit') throw new PreviewError('unexpected_field')
    if (
      typeof data.actionId !== 'string' ||
      !GENUI_KEY_PATTERN.test(data.actionId) ||
      FORBIDDEN_KEYS.has(data.actionId)
    ) {
      throw new PreviewError('invalid_request')
    }
    actionId = data.actionId
  } else if (decision === 'submit') {
    throw new PreviewError('invalid_request')
  }

  let state: unknown
  if (data.state !== undefined) {
    if (decision !== 'save' && decision !== 'submit') throw new PreviewError('unexpected_field')
    if (!isRecord(data.state)) throw new PreviewError('invalid_request')
    state = data.state
  } else if (decision === 'save' || decision === 'submit') {
    throw new PreviewError('invalid_request')
  }

  return {
    action: 'decide',
    anchor,
    decision,
    digest,
    confirmed: data.confirmed === true,
    ...(optionId !== undefined ? { optionId } : {}),
    ...(note !== undefined ? { note } : {}),
    ...(actionId !== undefined ? { actionId } : {}),
    ...(state !== undefined ? { state } : {}),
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
  private readonly htmlManager: LiveReviewHtmlManager
  private readonly computer: ReviewServiceOptions['computer']
  private closed = false

  constructor(context: ServiceContext, options?: ReviewServiceOptions) {
    this.context = context as ReviewServiceContext
    this.computer = options?.computer
    this.htmlManager = new LiveReviewHtmlManager({
      ...options?.htmlWindow,
      allowLocalHtmlWindow: options?.allowLocalHtmlWindow === true,
    })
  }

  async close(): Promise<void> {
    this.closed = true
    this.htmlManager.close()
  }

  async handle(
    id: number,
    _token: number,
    data: unknown,
  ): Promise<
    | WireReviewResult
    | WireGenUiPreviewResult
    | WireGenUiHtmlOpenResult
    | WireGenUiHtmlAnswerResult
    | WireGenUiHtmlCancelResult
  > {
    if (this.closed) throw new PreviewError('request_failed')
    const req = parseRequest(data)

    if (typeof this.context.reviewEntry !== 'function') {
      throw new PreviewError('operation_restricted')
    }

    if (req.action === 'cancelHtml') {
      return this.htmlManager.cancel({ rowId: id, req })
    }

    if (req.action === 'openHtml' || req.action === 'answerHtml') {
      if (!this.htmlManager.isAllowed()) {
        throw new PreviewError('operation_restricted')
      }
      if (req.action === 'answerHtml' && !req.confirmed) {
        throw new PreviewError('operation_restricted')
      }
    }

    const sessionId = this.context.session(id)
    const entry = this.context.reviewEntry(id, req.anchor)
    if (!entry) throw new PreviewError('not_found')

    const entryId = parseEntryId(entry.id)
    if (!entryId) throw new PreviewError('invalid_entry')

    const scope =
      entry.kind === 'computer_app' && this.computer
        ? { sessionId, generation: this.computer.generation(sessionId) }
        : undefined
    const projected = projectReviewEntry(entry, scope)
    if (!projected) throw new PreviewError('not_found')

    if (projected.review.digest !== req.digest) {
      throw new PreviewError('conflict')
    }

    if (req.action === 'openHtml') {
      return this.htmlManager.open({
        rowId: id,
        sessionId,
        anchor: req.anchor,
        entryId,
        entry,
        projected: projected.review,
        req,
      })
    }

    if (req.action === 'answerHtml') {
      const verified = this.htmlManager.consumeForAnswer({
        rowId: id,
        sessionId,
        anchor: req.anchor,
        entryId,
        entry,
        projected: projected.review,
        req,
      })
      try {
        if (verified.kind === 'save') {
          await this.context.port.request('genui.saveState', {
            sessionId,
            entryId,
            state: verified.state,
          })
        } else if (verified.kind === 'submit') {
          await this.context.port.request('genui.submit', {
            sessionId,
            entryId,
            action: verified.action,
            ...(verified.label !== undefined ? { label: verified.label } : {}),
            ...(verified.summary !== undefined ? { summary: verified.summary } : {}),
            state: verified.state,
            ...(verified.payload !== undefined ? { payload: verified.payload } : {}),
          })
        } else {
          await this.context.port.request('genui.dismiss', { sessionId, entryId })
        }
        return {
          ok: true,
          anchor: req.anchor,
          digest: req.digest,
          decision: verified.kind,
        }
      } catch (error: unknown) {
        throw classifyHostError(error)
      }
    }

    if (req.action === 'preview') {
      if (entry.kind !== 'genui' || entry.mode !== 'spec' || !projected.review.genui) {
        throw new PreviewError('operation_restricted')
      }
      const reprojected = previewGenUiDraft(
        entry,
        projected.review.genui,
        req.state,
        reviewProjectHelpers,
      )
      if (!reprojected.ok) {
        throw new PreviewError(reprojected.code)
      }
      return {
        ok: true,
        preview: true,
        anchor: req.anchor,
        digest: req.digest,
        genui: reprojected.genui,
      }
    }

    const allowedAction = projected.review.actions.find((action) => action.id === req.decision)
    if (!allowedAction) {
      throw new PreviewError('operation_restricted')
    }
    if (allowedAction.confirm && !req.confirmed) {
      throw new PreviewError('operation_restricted')
    }

    if (entry.kind === 'computer_app' && req.decision !== 'decline') {
      if (
        !req.confirmed ||
        scope?.generation === undefined ||
        !this.computer ||
        !(await this.computer.canApprove(sessionId, scope.generation))
      ) {
        throw new PreviewError('operation_restricted')
      }
      // The driver check is asynchronous. Re-bind the active replica and the exact
      // pending request after it, before delivering any positive decision.
      const current = this.context.reviewEntry(id, req.anchor)
      if (
        this.closed ||
        !current ||
        current.kind !== 'computer_app' ||
        this.context.session(id) !== sessionId ||
        this.computer.generation(sessionId) !== scope.generation ||
        projectReviewEntry(current, scope)?.review.digest !== req.digest
      ) {
        throw new PreviewError('conflict')
      }
    }
    try {
      const openArtifactId = await this.dispatch(sessionId, entryId, entry, projected.review, req)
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
    projected: WireReview,
    req: ParsedDecideRequest,
  ): Promise<string | undefined> {
    const { decision } = req
    switch (entry.kind) {
      case 'genui': {
        const activeOrWaiting = entry.status === 'waiting' || entry.status === 'active'
        if (!activeOrWaiting) throw new PreviewError('operation_restricted')
        if (decision === 'dismiss') {
          await this.context.port.request('genui.dismiss', { sessionId, entryId })
          return undefined
        }
        if (entry.mode !== 'spec' || !projected.genui) {
          throw new PreviewError('operation_restricted')
        }
        if (decision === 'save') {
          if (!projected.genui.canSave) throw new PreviewError('operation_restricted')
          const checked = validateAndMergeGenUiState(
            entry,
            projected.genui,
            req.state,
            undefined,
            reviewProjectHelpers,
          )
          if (!checked.ok) throw new PreviewError(checked.code)
          await this.context.port.request('genui.saveState', {
            sessionId,
            entryId,
            state: checked.mergedState,
          })
          return undefined
        }
        if (decision === 'submit') {
          if (!req.actionId) throw new PreviewError('invalid_request')
          const checked = validateAndMergeGenUiState(
            entry,
            projected.genui,
            req.state,
            req.actionId,
            reviewProjectHelpers,
          )
          if (!checked.ok) throw new PreviewError(checked.code)
          await this.context.port.request('genui.submit', {
            sessionId,
            entryId,
            action: req.actionId,
            ...(checked.label ? { label: checked.label } : {}),
            ...(checked.summary ? { summary: checked.summary } : {}),
            state: checked.mergedState,
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')
      }

      case 'decision':
        if (entry.status === 'waiting') {
          if (decision === 'pick') {
            if (!req.optionId || !entry.options.some((opt) => opt.id === req.optionId)) {
              throw new PreviewError('invalid_request')
            }
            await this.context.port.request('decisions.answer', {
              sessionId,
              entryId,
              kind: 'pick',
              optionId: req.optionId,
              ...(req.note ? { note: req.note } : {}),
            })
            return undefined
          }
          if (decision === 'revise') {
            if (!req.note) throw new PreviewError('empty_text')
            await this.context.port.request('decisions.answer', {
              sessionId,
              entryId,
              kind: 'revise',
              note: req.note,
            })
            return undefined
          }
          if (decision === 'none') {
            await this.context.port.request('decisions.answer', {
              sessionId,
              entryId,
              kind: 'none',
              ...(req.note ? { note: req.note } : {}),
            })
            return undefined
          }
        }
        if (entry.status === 'answered' && decision === 'undo') {
          await this.context.port.request('decisions.undo', { sessionId, entryId })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'control_ask':
        if (entry.outcome === null && decision === 'skip') {
          await this.context.port.request('control.answerAsk', {
            sessionId,
            entryId,
            outcome: 'skipped',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'surface_access':
        if (entry.decision === null && decision === 'decline') {
          await this.context.port.request('surfaces.answerAccess', {
            sessionId,
            entryId,
            decision: 'deny',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'device_access':
        if (entry.decision === null && decision === 'decline') {
          await this.context.port.request('devices.answerAccess', {
            sessionId,
            entryId,
            decision: 'deny',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'computer_app':
        if (
          entry.decision === null &&
          (decision === 'decline' || decision === 'use' || decision === 'all')
        ) {
          await this.context.port.request('computer.answerApp', {
            sessionId,
            entryId,
            decision: decision === 'decline' ? 'deny' : decision === 'use' ? 'session' : 'always',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'computer_setup':
        if (entry.outcome === null && decision === 'decline') {
          await this.context.port.request('computer.declineSetup', { sessionId, entryId })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'browser_origin':
        if (entry.decision === null && decision === 'decline') {
          await this.context.port.request('browser.answerOrigin', {
            sessionId,
            entryId,
            decision: 'deny',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'file_access':
        if (entry.source === 'tool' && entry.outcome === null && decision === 'decline') {
          await this.context.port.request('fileAccess.decline', { sessionId, entryId })
          return undefined
        }
        if (
          entry.source === 'fallback' &&
          entry.outcome === null &&
          !entry.dismissed &&
          decision === 'decline'
        ) {
          await this.context.port.request('fileAccess.dismissFallback', { sessionId, entryId })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'problem_report':
        if (entry.outcome === null && decision === 'skip') {
          await this.context.port.request('sessions.answerReport', {
            sessionId,
            entryId,
            outcome: { kind: 'skipped' },
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'ssh_access':
        if (entry.outcome === null && decision === 'decline') {
          await this.context.port.request('sessions.answerSshAccess', {
            sessionId,
            entryId,
            decision: 'deny',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'ssh_exec':
        if (entry.outcome === null && entry.phase === 'pending_exec' && decision === 'decline') {
          await this.context.port.request('sessions.answerSshExec', {
            sessionId,
            entryId,
            decision: 'deny',
          })
          return undefined
        }
        if (entry.outcome === null && entry.phase === 'pending_rollout' && decision === 'stop') {
          await this.context.port.request('sessions.answerSshRollout', {
            sessionId,
            entryId,
            decision: 'stop',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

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
