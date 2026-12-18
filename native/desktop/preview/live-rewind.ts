// Live rewind service for GPUI --live mode (`sessions.rewind`, `sessions.putBack`).
// Resolves real user entries exclusively through `context.rewindTarget`, verifies
// session operability and `.rewound` state through `context.recoverySession`, and
// enforces lossless plain-text and explicit confirmation guards before mutating.
import { PortRequestError } from '@shared/port-rpc'
import { isOwnPrompt } from '@shared/rewind'
import {
  stripLegacyBotContext,
  type SessionView,
  type ThreadEntry,
  type UserContent,
} from '@shared/thread'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_U32 = 0xffff_ffff
const MAX_PROMPT_CHARS = 256 * 1024
const HEX_64_RE = /^[a-f0-9]{64}$/

const STATUS_KEYS = new Set(['action'])
const INSPECT_KEYS = new Set(['action', 'anchor'])
const REWIND_KEYS = new Set(['action', 'anchor', 'draftText', 'confirmed'])
const PUT_BACK_KEYS = new Set(['action', 'confirmed', 'expectedTurns'])

export interface RewindTargetResolution {
  sessionId: string
  entry: ThreadEntry
}

export type RewindServiceContext = ServiceContext & {
  rewindTarget?(id: number, anchor: string): RewindTargetResolution | undefined
  recoverySession?(id: number): SessionView | undefined
}

export type RewindReason =
  | 'archived'
  | 'subagent'
  | 'worktree_unavailable'
  | 'older_thread'
  | 'agent_unsupported'
  | 'auth_required'
  | 'session_busy'
  | 'queue_pending'
  | 'interrupted'
  | 'target_unavailable'
  | 'not_editable'
  | 'non_text_content'
  | 'text_too_long'

export interface WireRewoundState {
  turns: number
}

export interface WireRewindStatus {
  kind: 'status'
  rewound: WireRewoundState | null
  canPutBack: boolean
  putBackReason: RewindReason | null
}

export interface WireRewindInspect {
  kind: 'inspect'
  anchor: string
  eligible: boolean
  reason: RewindReason | null
  filesBack: boolean
  alreadyRewoundTurns: number
}

export type PutBackBlockedReason = 'non_text_draft' | 'draft_too_long'

export interface WireRewindApplied {
  kind: 'rewound'
  anchor: string
  text: string
  rewoundTurns: number
  turnsAuthoritative: boolean
}

export interface WirePutBackApplied {
  kind: 'putBack'
  draftText: string
  alreadyCleared: boolean
}

export interface WirePutBackBlocked {
  kind: 'putBackBlocked'
  reason: PutBackBlockedReason
}

export type WireRewindResponse =
  WireRewindStatus | WireRewindInspect | WireRewindApplied | WirePutBackApplied | WirePutBackBlocked

type ParsedRequest =
  | { action: 'status' }
  | { action: 'inspect'; anchor: string }
  | { action: 'rewind'; anchor: string; draftText: string }
  | { action: 'putBack'; expectedTurns?: number }

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  conflict: 'conflict',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isPortRequestErrorLike(error: unknown): error is { code: string; data?: unknown } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function readPutBackBlockedReason(error: unknown): PutBackBlockedReason | null {
  if (!isPortRequestErrorLike(error) || error.code !== 'restricted') return null
  if (!isRecord(error.data)) return null
  const reason = error.data.reason
  if (reason === 'non_text_draft' || reason === 'draft_too_long') {
    return reason
  }
  return null
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (isPortRequestErrorLike(error) && Object.hasOwn(HOST_ERROR_CODES, error.code)) {
    return HOST_ERROR_CODES[error.code]!
  }
  return toSafeErrorCode(error, fallback)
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

function parseAnchor(value: unknown): string {
  if (typeof value !== 'string' || !HEX_64_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  if (action === 'status') {
    checkAllowedKeys(data, STATUS_KEYS)
    return { action: 'status' }
  }
  if (action === 'inspect') {
    checkAllowedKeys(data, INSPECT_KEYS)
    return { action: 'inspect', anchor: parseAnchor(data.anchor) }
  }
  if (action === 'rewind') {
    checkAllowedKeys(data, REWIND_KEYS)
    if (typeof data.confirmed !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    if (data.confirmed !== true) {
      throw new PreviewError('operation_restricted')
    }
    if (typeof data.draftText !== 'string') {
      throw new PreviewError('invalid_request')
    }
    if (data.draftText.length > MAX_PROMPT_CHARS) {
      throw new PreviewError('text_too_long')
    }
    return {
      action: 'rewind',
      anchor: parseAnchor(data.anchor),
      draftText: data.draftText,
    }
  }
  if (action === 'putBack') {
    checkAllowedKeys(data, PUT_BACK_KEYS)
    if (typeof data.confirmed !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    if (data.confirmed !== true) {
      throw new PreviewError('operation_restricted')
    }
    let expectedTurns: number | undefined
    if (data.expectedTurns !== undefined) {
      if (
        typeof data.expectedTurns !== 'number' ||
        !Number.isSafeInteger(data.expectedTurns) ||
        data.expectedTurns < 1 ||
        data.expectedTurns > MAX_U32
      ) {
        throw new PreviewError('invalid_request')
      }
      expectedTurns = data.expectedTurns
    }
    return { action: 'putBack', ...(expectedTurns !== undefined ? { expectedTurns } : {}) }
  }
  throw new PreviewError('unsupported_op')
}

function isEditableOrigin(origin: SessionView['origin'] | undefined): boolean {
  return (
    origin === undefined ||
    origin === 'user' ||
    origin === 'bot_main' ||
    origin === 'routine' ||
    origin === 'task'
  )
}

function projectRewound(session: SessionView): WireRewoundState | null {
  const rewound = session.rewound
  if (!isRecord(rewound)) return null
  if (
    typeof rewound.turns !== 'number' ||
    !Number.isSafeInteger(rewound.turns) ||
    rewound.turns < 1 ||
    rewound.turns > MAX_U32
  ) {
    return null
  }
  return { turns: rewound.turns }
}

function statusBlockReason(status: SessionView['status'] | undefined): RewindReason | null {
  switch (status) {
    // `closed` is a cold/detached idle session (including right after `sessions.rewind`),
    // which the host revives on demand for both further rewinds and `putBack`.
    case 'ready':
    case 'closed':
    case 'failed':
      return null
    case 'auth_required':
      return 'auth_required'
    case 'starting':
    case 'running':
    case 'awaiting_permission':
    default:
      return 'session_busy'
  }
}

function sessionBlockReason(
  summary: ReturnType<ServiceContext['sessionDirectory']['get']>,
  view: SessionView,
): RewindReason | null {
  if (summary?.archivedAt != null) return 'archived'
  if (summary?.child) return 'subagent'
  if (!isEditableOrigin(view.origin) || view.parentId != null) return 'subagent'
  if (summary?.worktree?.state === 'gone' || summary?.worktree?.state === 'removed') {
    return 'worktree_unavailable'
  }
  if (view.interrupted != null) return 'interrupted'
  if ((view.queue?.length ?? 0) > 0 || (view.pendingInterSession?.length ?? 0) > 0) {
    return 'queue_pending'
  }
  const viewStatusBlock = statusBlockReason(view.status)
  if (viewStatusBlock !== null) return viewStatusBlock
  if (summary?.status !== undefined) {
    const summaryStatusBlock = statusBlockReason(summary.status)
    if (summaryStatusBlock !== null) return summaryStatusBlock
  }
  if (
    view.waitingBackground === true ||
    view.heldOutside === true ||
    view.background?.some((task) => task.status === 'running')
  ) {
    return 'session_busy'
  }
  return null
}

function mapBlockToError(reason: RewindReason): SafeErrorCode {
  switch (reason) {
    case 'archived':
      return 'session_closed'
    case 'auth_required':
      return 'auth_required'
    case 'session_busy':
    case 'queue_pending':
    case 'interrupted':
      return 'session_busy'
    case 'text_too_long':
      return 'text_too_long'
    default:
      return 'operation_restricted'
  }
}

function inspectLosslessUserEntry(
  entry: ThreadEntry,
): { ok: true; text: string } | { ok: false; reason: RewindReason } {
  if (!isOwnPrompt(entry)) {
    return { ok: false, reason: 'not_editable' }
  }
  if (
    entry.device !== undefined ||
    entry.channel !== undefined ||
    entry.shown === true ||
    (entry.attached !== undefined && entry.attached.length > 0)
  ) {
    return { ok: false, reason: 'not_editable' }
  }
  if (!Array.isArray(entry.content) || entry.content.length === 0) {
    return { ok: false, reason: 'non_text_content' }
  }
  const parts: string[] = []
  for (const item of entry.content) {
    if (!isRecord(item) || item.type !== 'text' || typeof item.text !== 'string') {
      return { ok: false, reason: 'non_text_content' }
    }
    if (item.command !== undefined) {
      return { ok: false, reason: 'non_text_content' }
    }
    if (stripLegacyBotContext(item.text) !== item.text) {
      return { ok: false, reason: 'non_text_content' }
    }
    parts.push(item.text)
  }
  const text = parts.join('\n')
  if (text.length === 0) {
    return { ok: false, reason: 'non_text_content' }
  }
  if (text.length > MAX_PROMPT_CHARS) {
    return { ok: false, reason: 'text_too_long' }
  }
  return { ok: true, text }
}

function extractLosslessPlainText(
  content: unknown,
  allowEmpty: boolean,
): { ok: true; text: string } | { ok: false; reason: 'non_text_draft' | 'draft_too_long' } {
  if (!Array.isArray(content)) {
    return { ok: false, reason: 'non_text_draft' }
  }
  if (content.length === 0) {
    return allowEmpty ? { ok: true, text: '' } : { ok: false, reason: 'non_text_draft' }
  }
  const parts: string[] = []
  let units = 0
  for (let i = 0; i < content.length; i++) {
    const item = content[i]
    if (!isRecord(item) || item.type !== 'text' || typeof item.text !== 'string') {
      return { ok: false, reason: 'non_text_draft' }
    }
    if (item.command !== undefined) {
      return { ok: false, reason: 'non_text_draft' }
    }
    if (stripLegacyBotContext(item.text) !== item.text) {
      return { ok: false, reason: 'non_text_draft' }
    }
    if (i > 0) units += 1
    units += item.text.length
    if (units > MAX_PROMPT_CHARS) {
      return { ok: false, reason: 'draft_too_long' }
    }
    parts.push(item.text)
  }
  const text = parts.join('\n')
  if (!allowEmpty && text.length === 0) {
    return { ok: false, reason: 'non_text_draft' }
  }
  return { ok: true, text }
}

export class RewindService {
  private readonly inFlight = new Set<string>()
  private closed = false

  constructor(private readonly context: RewindServiceContext) {}

  private resolveBoundSession(rowId: number): {
    sessionId: string
    view: SessionView
    summary: ReturnType<ServiceContext['sessionDirectory']['get']>
  } {
    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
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
    const summary = this.context.sessionDirectory.get(sessionId)
    if (!summary) {
      throw new PreviewError('session_not_started')
    }
    if (summary.id !== sessionId) {
      throw new PreviewError('conflict')
    }
    return { sessionId, view, summary }
  }

  private async readAgentRewindCapability(
    agentId: string,
    rowId: number,
    sessionId: string,
  ): Promise<{ supported: boolean; filesBack: boolean }> {
    let statuses: unknown
    try {
      statuses = await this.context.port.request('agents.list', undefined)
    } catch (error: unknown) {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    }
    if (this.closed) throw new PreviewError('request_failed')
    const currentId = this.context.session(rowId)
    if (currentId !== sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('conflict')
    }
    if (!Array.isArray(statuses)) {
      return { supported: false, filesBack: false }
    }
    const agent = statuses.find((item) => isRecord(item) && item.id === agentId)
    if (!isRecord(agent) || !isRecord(agent.capabilities)) {
      return { supported: false, filesBack: false }
    }
    return {
      supported: agent.capabilities.rewind === true,
      filesBack: agent.capabilities.rewindFiles === true,
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<WireRewindResponse> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseRequestToken(token)
    const request = parseRequest(data)

    const { sessionId, view, summary } = this.resolveBoundSession(rowId)

    if (request.action === 'status') {
      const rewound = projectRewound(view)
      const block = sessionBlockReason(summary, view)
      return {
        kind: 'status',
        rewound,
        canPutBack: rewound !== null && block === null,
        putBackReason: rewound !== null ? block : null,
      }
    }

    if (request.action === 'inspect') {
      if (typeof this.context.rewindTarget !== 'function') {
        throw new PreviewError('operation_restricted')
      }
      const alreadyRewoundTurns = projectRewound(view)?.turns ?? 0
      const target = this.context.rewindTarget(rowId, request.anchor)
      if (target && target.sessionId !== sessionId) {
        throw new PreviewError('conflict')
      }
      const block = sessionBlockReason(summary, view)
      if (block !== null) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: block,
          filesBack: false,
          alreadyRewoundTurns,
        }
      }
      if (view.noRewind === true) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: 'older_thread',
          filesBack: false,
          alreadyRewoundTurns,
        }
      }
      if (!target) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: 'target_unavailable',
          filesBack: false,
          alreadyRewoundTurns,
        }
      }
      const entryCheck = inspectLosslessUserEntry(target.entry)
      if (!entryCheck.ok) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: entryCheck.reason,
          filesBack: false,
          alreadyRewoundTurns,
        }
      }
      const cap = await this.readAgentRewindCapability(view.agentId, rowId, sessionId)
      const latest = this.resolveBoundSession(rowId)
      if (latest.sessionId !== sessionId) {
        throw new PreviewError('conflict')
      }
      const latestTurns = projectRewound(latest.view)?.turns ?? 0
      const latestBlock = sessionBlockReason(latest.summary, latest.view)
      if (latestBlock !== null) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: latestBlock,
          filesBack: false,
          alreadyRewoundTurns: latestTurns,
        }
      }
      if (latest.view.noRewind === true) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: 'older_thread',
          filesBack: false,
          alreadyRewoundTurns: latestTurns,
        }
      }
      const latestTarget = this.context.rewindTarget(rowId, request.anchor)
      if (!latestTarget || latestTarget.sessionId !== sessionId) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: 'target_unavailable',
          filesBack: false,
          alreadyRewoundTurns: latestTurns,
        }
      }
      const latestEntryCheck = inspectLosslessUserEntry(latestTarget.entry)
      if (!latestEntryCheck.ok) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: latestEntryCheck.reason,
          filesBack: false,
          alreadyRewoundTurns: latestTurns,
        }
      }
      if (!cap.supported) {
        return {
          kind: 'inspect',
          anchor: request.anchor,
          eligible: false,
          reason: 'agent_unsupported',
          filesBack: false,
          alreadyRewoundTurns: latestTurns,
        }
      }
      return {
        kind: 'inspect',
        anchor: request.anchor,
        eligible: true,
        reason: null,
        filesBack: cap.filesBack,
        alreadyRewoundTurns: latestTurns,
      }
    }

    if (request.action === 'rewind') {
      if (typeof this.context.rewindTarget !== 'function') {
        throw new PreviewError('operation_restricted')
      }
      if (this.inFlight.has(sessionId)) {
        throw new PreviewError('session_busy')
      }
      const block = sessionBlockReason(summary, view)
      if (block !== null) {
        throw new PreviewError(mapBlockToError(block))
      }
      if (view.noRewind === true) {
        throw new PreviewError('operation_restricted')
      }
      const initialTarget = this.context.rewindTarget(rowId, request.anchor)
      if (!initialTarget || initialTarget.sessionId !== sessionId) {
        throw new PreviewError('conflict')
      }
      const initialCheck = inspectLosslessUserEntry(initialTarget.entry)
      if (!initialCheck.ok) {
        throw new PreviewError(mapBlockToError(initialCheck.reason))
      }

      this.inFlight.add(sessionId)
      try {
        const cap = await this.readAgentRewindCapability(view.agentId, rowId, sessionId)
        if (!cap.supported) {
          throw new PreviewError('operation_restricted')
        }
        const latest = this.resolveBoundSession(rowId)
        if (latest.sessionId !== sessionId) {
          throw new PreviewError('conflict')
        }
        const latestBlock = sessionBlockReason(latest.summary, latest.view)
        if (latestBlock !== null) {
          throw new PreviewError(mapBlockToError(latestBlock))
        }
        if (latest.view.noRewind === true) {
          throw new PreviewError('operation_restricted')
        }
        const latestTarget = this.context.rewindTarget(rowId, request.anchor)
        if (
          !latestTarget ||
          latestTarget.sessionId !== sessionId ||
          latestTarget.entry.id !== initialTarget.entry.id
        ) {
          throw new PreviewError('conflict')
        }
        const latestCheck = inspectLosslessUserEntry(latestTarget.entry)
        if (!latestCheck.ok) {
          throw new PreviewError(mapBlockToError(latestCheck.reason))
        }

        const priorTurns = projectRewound(latest.view)?.turns ?? 0
        const draft: UserContent[] =
          request.draftText.trim().length > 0 ? [{ type: 'text', text: request.draftText }] : []

        const response = await this.context.port.request('sessions.rewind', {
          sessionId,
          entryId: latestTarget.entry.id,
          draft,
        })
        if (this.closed) throw new PreviewError('request_failed')
        if (this.context.session(rowId) !== sessionId || !this.context.listed(sessionId)) {
          throw new PreviewError('conflict')
        }
        const extracted = extractLosslessPlainText(
          isRecord(response) ? response.content : undefined,
          false,
        )
        if (!extracted.ok) {
          throw new PreviewError(
            extracted.reason === 'draft_too_long' ? 'text_too_long' : 'operation_restricted',
          )
        }

        const afterView = this.context.recoverySession?.(rowId)
        const afterRewound =
          afterView && afterView.id === sessionId ? projectRewound(afterView) : null
        const turnsAuthoritative = afterRewound !== null && afterRewound.turns > priorTurns
        const rewoundTurns = turnsAuthoritative ? afterRewound.turns : priorTurns + 1

        return {
          kind: 'rewound',
          anchor: request.anchor,
          text: extracted.text,
          rewoundTurns,
          turnsAuthoritative,
        }
      } catch (error: unknown) {
        throw new PreviewError(mapHostError(error, 'request_failed'))
      } finally {
        this.inFlight.delete(sessionId)
      }
    }

    // action === 'putBack'
    if (this.inFlight.has(sessionId)) {
      throw new PreviewError('session_busy')
    }
    const block = sessionBlockReason(summary, view)
    if (block !== null) {
      throw new PreviewError(mapBlockToError(block))
    }
    const currentRewound = projectRewound(view)
    if (!currentRewound) {
      return {
        kind: 'putBack',
        draftText: '',
        alreadyCleared: true,
      }
    }
    if (request.expectedTurns !== undefined && currentRewound.turns !== request.expectedTurns) {
      throw new PreviewError('conflict')
    }

    this.inFlight.add(sessionId)
    try {
      const response = await this.context.port.request('sessions.putBack', {
        sessionId,
        textDraftOnly: true,
      })
      if (this.closed) throw new PreviewError('request_failed')
      if (this.context.session(rowId) !== sessionId || !this.context.listed(sessionId)) {
        throw new PreviewError('conflict')
      }
      const extracted = extractLosslessPlainText(
        isRecord(response) ? response.draft : undefined,
        true,
      )
      if (!extracted.ok) {
        throw new PreviewError(
          extracted.reason === 'draft_too_long' ? 'text_too_long' : 'operation_restricted',
        )
      }
      return {
        kind: 'putBack',
        draftText: extracted.text,
        alreadyCleared: false,
      }
    } catch (error: unknown) {
      const blockedReason = readPutBackBlockedReason(error)
      if (blockedReason !== null) {
        return { kind: 'putBackBlocked', reason: blockedReason }
      }
      throw new PreviewError(mapHostError(error, 'request_failed'))
    } finally {
      this.inFlight.delete(sessionId)
    }
  }

  async close(): Promise<void> {
    this.closed = true
  }
}
