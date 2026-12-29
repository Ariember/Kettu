// Live queue-undo and main-session immediate queue send/steer service for GPUI --live mode.
// Verifies current row binding, agent steering capability, and queue membership via
// ServiceContext.recoverySession and agents.list, keeps host itemId/sessionId credentials
// inside Node behind an expiring opaque handle for undo, and delegates explicitly to
// sessions.unqueue(holdForUndo: true), sessions.restoreUnqueued, sessions.discardUnqueued,
// sessions.steer, and sessions.sendNow without cancelling an active undo window.
import { randomBytes } from 'node:crypto'
import type { AgentStatus, HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { PortRequestError } from '@shared/port-rpc'
import type { QueuedPrompt, SessionView } from '@shared/thread'
import type { ServiceContext } from './live-services'
import { parseEntryId, PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_U32 = 0xffff_ffff
const HEX_48_RE = /^[a-f0-9]{48}$/
const DEFAULT_UNDO_WINDOW_MS = 8_000
const MIN_UNDO_WINDOW_MS = 50
const MAX_UNDO_WINDOW_MS = 60_000

const REMOVE_KEYS = new Set(['action', 'entry'])
const RESTORE_KEYS = new Set(['action', 'handle'])
const DISCARD_KEYS = new Set(['action', 'handle'])
const CAPABILITIES_KEYS = new Set(['action'])
const IMMEDIATE_SEND_KEYS = new Set(['action', 'entry'])
const SEND_FIRST_KEYS = new Set(['action', 'expectedEntry', 'mode'])

export interface QueueundoServiceOptions {
  now?: () => number
  windowMs?: number
}

export type WireQueueundoResponse =
  | {
      kind: 'removed'
      handle: string
      windowMs: number
      attachmentCount: number
    }
  | {
      kind: 'restored'
      handle: string
      restored: boolean
    }
  | {
      kind: 'discarded'
      handle?: string
      discarded: boolean
    }
  | {
      kind: 'capabilities'
      agentId: string
      steering: boolean
      quickReply?: true
      canInterruptOrSteer: boolean
      heldOutside: boolean
      activeRunning: boolean
      firstSendableEntry: string | null
    }
  | {
      kind: 'steered'
      entry: string
    }
  | {
      kind: 'sentNow'
      entry: string
    }

export type WireQueueundoPushEvent =
  | {
      kind: 'expired'
      handle: string
    }
  | {
      kind: 'capabilitiesChanged'
    }
  | {
      kind: 'cleanupFailed'
      error: 'cleanup_failed'
    }

type QueueundoServiceContext = ServiceContext & {
  recoverySession?(id: number): SessionView | undefined
}

type ParsedRequest =
  | { action: 'remove'; entry: string }
  | { action: 'restore'; handle: string }
  | { action: 'discard'; handle?: string }
  | { action: 'capabilities' }
  | { action: 'steer'; entry: string }
  | { action: 'sendNow'; entry: string }
  | { action: 'sendFirst'; expectedEntry: string; mode: 'steer' | 'sendNow' }

interface HeldQueueUndo {
  handle: string
  rowId: number
  sessionId: string
  itemId: string
  attachmentCount: number
  createdAt: number
  expiresAt: number
  timer: ReturnType<typeof setTimeout> | null
}

interface WatchedRow {
  sessionId: string
  agentId: string
}

interface ImmediateSendState {
  heldOutside: boolean
  activeRunning: boolean
  canInterruptOrSteer: boolean
}

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  conflict: 'conflict',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
}

const PERMANENT_RESTORE_ERRORS = new Set<SafeErrorCode>([
  'not_found',
  'conflict',
  'session_closed',
  'operation_restricted',
  'invalid_request',
  'invalid_entry',
])

const IDEMPOTENT_DISCARD_ERRORS = new Set<SafeErrorCode>(['not_found', 'session_closed'])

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

function parseHandle(value: unknown): string {
  if (typeof value !== 'string' || !HEX_48_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  if (action === 'remove') {
    checkAllowedKeys(data, REMOVE_KEYS)
    const entry = parseEntryId(data.entry)
    if (!entry) throw new PreviewError('invalid_entry')
    return { action: 'remove', entry }
  }
  if (action === 'restore') {
    checkAllowedKeys(data, RESTORE_KEYS)
    return { action: 'restore', handle: parseHandle(data.handle) }
  }
  if (action === 'discard') {
    checkAllowedKeys(data, DISCARD_KEYS)
    const handle = data.handle === undefined ? undefined : parseHandle(data.handle)
    return handle === undefined ? { action: 'discard' } : { action: 'discard', handle }
  }
  if (action === 'capabilities') {
    checkAllowedKeys(data, CAPABILITIES_KEYS)
    return { action: 'capabilities' }
  }
  if (action === 'steer' || action === 'sendNow') {
    checkAllowedKeys(data, IMMEDIATE_SEND_KEYS)
    const entry = parseEntryId(data.entry)
    if (!entry) throw new PreviewError('invalid_entry')
    return { action, entry }
  }
  if (action === 'sendFirst') {
    checkAllowedKeys(data, SEND_FIRST_KEYS)
    const expectedEntry = parseEntryId(data.expectedEntry)
    if (!expectedEntry) throw new PreviewError('invalid_entry')
    if (data.mode !== 'steer' && data.mode !== 'sendNow') {
      throw new PreviewError('invalid_request')
    }
    return { action: 'sendFirst', expectedEntry, mode: data.mode }
  }
  throw new PreviewError('unsupported_op')
}

function countQueuedAttachments(item: QueuedPrompt): number {
  if (!Array.isArray(item.content)) return 0
  let count = 0
  for (const part of item.content) {
    if (
      isRecord(part) &&
      part.type === 'ref' &&
      isRecord(part.ref) &&
      part.ref.kind === 'attachment'
    ) {
      count++
    }
  }
  return count
}

function canSendQueuedPromptNow(item: QueuedPrompt): boolean {
  return Array.isArray(item.content) && item.content.length > 0
}

function isQueuedPromptSendable(item: QueuedPrompt): boolean {
  if (item.from?.ended) return false
  if (item.kettu || item.approval) return false
  return canSendQueuedPromptNow(item)
}

function isArrayValue(value: unknown): boolean {
  return Array.isArray(value)
}

function isQueuedPromptItem(item: QueuedPrompt | undefined): item is QueuedPrompt {
  return (
    item !== null &&
    item !== undefined &&
    typeof item === 'object' &&
    typeof item.id === 'string' &&
    Array.isArray(item.content)
  )
}

function firstSendableQueuedPrompt(
  queue: readonly QueuedPrompt[] | undefined,
): QueuedPrompt | null {
  if (!queue || !isArrayValue(queue)) return null
  for (const item of queue) {
    if (isQueuedPromptItem(item) && isQueuedPromptSendable(item)) return item
  }
  return null
}

function evaluateImmediateSend(view: SessionView): ImmediateSendState {
  const heldOutside = view.heldOutside === true
  const waitingBackground = view.status === 'running' && view.waitingBackground === true
  const activeRunning = view.status === 'running' && !waitingBackground
  const canInterruptOrSteer =
    !heldOutside && (view.origin !== 'subagent' || view.turnStartedAt != null)
  return { heldOutside, activeRunning, canInterruptOrSteer }
}

function isRealLiveAgentId(agentId: unknown): agentId is string {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) !== 'fake-agent'
}

function clampWindowMs(raw: number | undefined): number {
  if (typeof raw !== 'number' || !Number.isFinite(raw)) return DEFAULT_UNDO_WINDOW_MS
  return Math.max(MIN_UNDO_WINDOW_MS, Math.min(MAX_UNDO_WINDOW_MS, Math.floor(raw)))
}

export class QueueundoService {
  private readonly context: QueueundoServiceContext
  private readonly now: () => number
  private readonly windowMs: number
  private readonly heldByHandle = new Map<string, HeldQueueUndo>()
  private readonly heldBySession = new Map<string, HeldQueueUndo>()
  private readonly inFlightUndo = new Set<string>()
  private readonly inFlightSend = new Set<string>()
  private readonly watchedRows = new Map<number, WatchedRow>()
  private agentSteering: Map<string, { steering: boolean; quickReply: boolean }> | null = null
  private closed = false

  constructor(context: ServiceContext, options?: QueueundoServiceOptions) {
    this.context = context as QueueundoServiceContext
    this.now = options?.now ?? (() => Date.now())
    this.windowMs = clampWindowMs(options?.windowMs)
  }

  receive(event: HostEvent): void {
    if (this.closed || !isRecord(event)) return
    if (event.type === 'session.removed' && typeof event.sessionId === 'string') {
      this.expireSessionLocal(event.sessionId)
      this.invalidateWatchedSession(event.sessionId, true)
      return
    }
    if (
      event.type === 'session.summary' &&
      isRecord(event.summary) &&
      typeof event.summary.id === 'string'
    ) {
      if (event.summary.archivedAt != null) {
        this.expireSessionLocal(event.summary.id)
        this.invalidateWatchedSession(event.summary.id, true)
        return
      }
      if (typeof event.summary.agentId === 'string') {
        for (const [rowId, watched] of this.watchedRows) {
          if (watched.sessionId === event.summary.id && watched.agentId !== event.summary.agentId) {
            watched.agentId = event.summary.agentId
            this.emitPush(rowId, { kind: 'capabilitiesChanged' })
          }
        }
      }
      return
    }
    if (
      event.type === 'session.patches' &&
      isRecord(event.batch) &&
      typeof event.batch.sessionId === 'string' &&
      Array.isArray(event.batch.patches)
    ) {
      const touchesEligibility = event.batch.patches.some(
        (patch) =>
          isRecord(patch) &&
          patch.op === 'session.update' &&
          isRecord(patch.changes) &&
          ('status' in patch.changes ||
            'waitingBackground' in patch.changes ||
            'heldOutside' in patch.changes ||
            'turnStartedAt' in patch.changes ||
            'agentId' in patch.changes ||
            'queue' in patch.changes),
      )
      if (touchesEligibility) {
        this.invalidateWatchedSession(event.batch.sessionId, false)
      }
      return
    }
    if (
      event.type === 'agent.status' &&
      isRecord(event.status) &&
      typeof event.status.id === 'string'
    ) {
      const status = event.status as AgentStatus
      const steering = isRecord(status.capabilities) && status.capabilities.steering === true
      if (this.agentSteering) {
        this.agentSteering.set(status.id, {
          steering,
          quickReply: status.capabilities?.quickReply === true,
        })
      }
      this.invalidateWatchedAgent(status.id)
      return
    }
    if (event.type === 'agent.removed' && typeof event.agentId === 'string') {
      this.agentSteering?.delete(event.agentId)
      this.invalidateWatchedAgent(event.agentId)
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<WireQueueundoResponse> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseRequestToken(token)
    const request = parseRequest(data)
    this.pruneExpired()

    switch (request.action) {
      case 'remove':
        return this.handleRemove(rowId, request.entry)
      case 'restore':
        return this.handleRestore(rowId, request.handle)
      case 'discard':
        return this.handleDiscard(rowId, request.handle)
      case 'capabilities':
        return this.handleCapabilities(rowId)
      case 'steer':
        return this.handleImmediateSend(rowId, request.entry, 'steer', false)
      case 'sendNow':
        return this.handleImmediateSend(rowId, request.entry, 'sendNow', false)
      case 'sendFirst':
        return this.handleImmediateSend(rowId, request.expectedEntry, request.mode, true)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    for (const entry of this.heldByHandle.values()) {
      if (entry.timer) {
        clearTimeout(entry.timer)
        entry.timer = null
      }
    }
    this.heldByHandle.clear()
    this.heldBySession.clear()
    this.inFlightUndo.clear()
    this.inFlightSend.clear()
    this.watchedRows.clear()
    this.agentSteering = null
  }

  private resolveBoundSession(rowId: number): { sessionId: string; view: SessionView } {
    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    const summary = this.context.sessionDirectory.get(sessionId)
    if (summary?.archivedAt != null) {
      throw new PreviewError('session_closed')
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
    return { sessionId, view }
  }

  private async resolveAgentSteering(agentId: string): Promise<boolean> {
    if (!isRealLiveAgentId(agentId)) return false
    if (this.agentSteering && this.agentSteering.has(agentId)) {
      return this.agentSteering.get(agentId)?.steering === true
    }
    let raw: unknown
    try {
      raw = await this.context.port.request('agents.list', undefined)
    } catch (error: unknown) {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    }
    if (this.closed) throw new PreviewError('request_failed')
    if (!Array.isArray(raw)) {
      throw new PreviewError('request_failed')
    }
    const next = new Map<string, { steering: boolean; quickReply: boolean }>()
    for (const item of raw) {
      if (!isRecord(item) || typeof item.id !== 'string') continue
      const steering = isRecord(item.capabilities) && item.capabilities.steering === true
      next.set(item.id, {
        steering,
        quickReply: isRecord(item.capabilities) && item.capabilities.quickReply === true,
      })
    }
    this.agentSteering = next
    return next.get(agentId)?.steering === true
  }

  private emitPush(rowId: number, payload: WireQueueundoPushEvent): void {
    if (this.closed) return
    try {
      this.context.emit(rowId, payload)
    } catch {
      // Ignore emit failures during teardown.
    }
  }

  private invalidateWatchedSession(sessionId: string, remove: boolean): void {
    for (const [rowId, watched] of [...this.watchedRows.entries()]) {
      if (watched.sessionId !== sessionId) continue
      if (remove) this.watchedRows.delete(rowId)
      this.emitPush(rowId, { kind: 'capabilitiesChanged' })
    }
  }

  private invalidateWatchedAgent(agentId: string): void {
    for (const [rowId, watched] of [...this.watchedRows.entries()]) {
      if (watched.agentId !== agentId) continue
      this.emitPush(rowId, { kind: 'capabilitiesChanged' })
    }
  }

  private detachHeld(entry: HeldQueueUndo): void {
    if (entry.timer) {
      clearTimeout(entry.timer)
      entry.timer = null
    }
    if (this.heldByHandle.get(entry.handle) === entry) {
      this.heldByHandle.delete(entry.handle)
    }
    if (this.heldBySession.get(entry.sessionId) === entry) {
      this.heldBySession.delete(entry.sessionId)
    }
  }

  private expireSessionLocal(sessionId: string): void {
    const entry = this.heldBySession.get(sessionId)
    if (!entry) return
    this.detachHeld(entry)
    this.emitPush(entry.rowId, { kind: 'expired', handle: entry.handle })
  }

  private async releaseDiscardedOnHost(
    rowId: number,
    sessionId: string,
    itemId: string,
  ): Promise<void> {
    if (this.closed) return
    try {
      await this.context.port.request('sessions.discardUnqueued', {
        sessionId,
        itemId,
      })
    } catch (error: unknown) {
      const code = mapHostError(error, 'cleanup_failed')
      if (IDEMPOTENT_DISCARD_ERRORS.has(code)) return
      this.emitPush(rowId, { kind: 'cleanupFailed', error: 'cleanup_failed' })
    }
  }

  private async expireAndDiscardOnHost(entry: HeldQueueUndo): Promise<void> {
    if (this.heldByHandle.get(entry.handle) !== entry) return
    if (this.inFlightUndo.has(entry.sessionId)) return
    this.detachHeld(entry)
    this.emitPush(entry.rowId, { kind: 'expired', handle: entry.handle })
    await this.releaseDiscardedOnHost(entry.rowId, entry.sessionId, entry.itemId)
  }

  private armTimer(entry: HeldQueueUndo, delayMs: number): void {
    if (entry.timer) {
      clearTimeout(entry.timer)
      entry.timer = null
    }
    if (this.closed) return
    const timer = setTimeout(
      () => {
        if (entry.timer === timer) entry.timer = null
        void this.expireAndDiscardOnHost(entry)
      },
      Math.max(0, delayMs),
    )
    timer.unref?.()
    entry.timer = timer
  }

  private pruneExpired(): void {
    const current = this.now()
    for (const entry of [...this.heldByHandle.values()]) {
      if (current >= entry.expiresAt && !this.inFlightUndo.has(entry.sessionId)) {
        void this.expireAndDiscardOnHost(entry)
      }
    }
  }

  private async handleCapabilities(rowId: number): Promise<WireQueueundoResponse> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    if (!isRealLiveAgentId(view.agentId)) {
      throw new PreviewError('operation_restricted')
    }
    const steering = await this.resolveAgentSteering(view.agentId)
    const after = this.resolveBoundSession(rowId)
    if (after.sessionId !== sessionId || after.view.agentId !== view.agentId) {
      throw new PreviewError('conflict')
    }
    this.watchedRows.set(rowId, { sessionId, agentId: after.view.agentId })
    const state = evaluateImmediateSend(after.view)
    const firstSendable = firstSendableQueuedPrompt(after.view.queue)
    return {
      kind: 'capabilities',
      agentId: after.view.agentId,
      steering,
      ...(this.agentSteering?.get(after.view.agentId)?.quickReply
        ? { quickReply: true as const }
        : {}),
      canInterruptOrSteer: state.canInterruptOrSteer,
      heldOutside: state.heldOutside,
      activeRunning: state.activeRunning,
      firstSendableEntry: firstSendable ? firstSendable.id : null,
    }
  }

  private async handleImmediateSend(
    rowId: number,
    entryId: string,
    mode: 'steer' | 'sendNow',
    requireFirstSendable: boolean,
  ): Promise<WireQueueundoResponse> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    if (!isRealLiveAgentId(view.agentId)) {
      throw new PreviewError('operation_restricted')
    }
    if (this.inFlightSend.has(sessionId) || this.inFlightUndo.has(sessionId)) {
      throw new PreviewError('session_busy')
    }
    const state = evaluateImmediateSend(view)
    if (state.heldOutside || !state.canInterruptOrSteer) {
      throw new PreviewError('operation_restricted')
    }
    if (!state.activeRunning) {
      throw new PreviewError('session_busy')
    }
    if (!Array.isArray(view.queue)) {
      throw new PreviewError('not_found')
    }
    if (requireFirstSendable) {
      const first = firstSendableQueuedPrompt(view.queue)
      if (!first) {
        throw new PreviewError('not_found')
      }
      if (first.id !== entryId) {
        throw new PreviewError('conflict')
      }
    } else {
      const target = view.queue.find(
        (item) => isRecord(item) && item.id === entryId && !item.approval,
      )
      if (!target) {
        throw new PreviewError('not_found')
      }
      if (!canSendQueuedPromptNow(target)) {
        throw new PreviewError('operation_restricted')
      }
    }

    this.inFlightSend.add(sessionId)
    try {
      if (mode === 'steer') {
        const canSteer = await this.resolveAgentSteering(view.agentId)
        if (!canSteer) {
          throw new PreviewError('operation_restricted')
        }
        // Re-verify binding, eligibility, and queue membership after capability lookup
        // so a row switch or concurrent removal never delivers to the wrong session.
        const after = this.resolveBoundSession(rowId)
        if (after.sessionId !== sessionId || after.view.agentId !== view.agentId) {
          throw new PreviewError('conflict')
        }
        const afterState = evaluateImmediateSend(after.view)
        if (afterState.heldOutside || !afterState.canInterruptOrSteer) {
          throw new PreviewError('operation_restricted')
        }
        if (!afterState.activeRunning) {
          throw new PreviewError('session_busy')
        }
        if (requireFirstSendable) {
          const afterFirst = firstSendableQueuedPrompt(after.view.queue)
          if (!afterFirst) {
            throw new PreviewError('not_found')
          }
          if (afterFirst.id !== entryId) {
            throw new PreviewError('conflict')
          }
        } else {
          const stillQueued = Array.isArray(after.view.queue)
            ? after.view.queue.find(
                (item) => isRecord(item) && item.id === entryId && !item.approval,
              )
            : undefined
          if (!stillQueued) {
            throw new PreviewError('not_found')
          }
          if (!canSendQueuedPromptNow(stillQueued)) {
            throw new PreviewError('operation_restricted')
          }
        }
        await this.context.port.request('sessions.steer', { sessionId, itemId: entryId })
        if (this.closed) throw new PreviewError('request_failed')
        return { kind: 'steered', entry: entryId }
      }

      await this.context.port.request('sessions.sendNow', { sessionId, itemId: entryId })
      if (this.closed) throw new PreviewError('request_failed')
      return { kind: 'sentNow', entry: entryId }
    } catch (error: unknown) {
      throw new PreviewError(mapHostError(error, 'sendnow_failed'))
    } finally {
      this.inFlightSend.delete(sessionId)
    }
  }

  private async handleRemove(rowId: number, entryId: string): Promise<WireQueueundoResponse> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    if (!Array.isArray(view.queue)) {
      throw new PreviewError('not_found')
    }
    const target = view.queue.find(
      (item) => isRecord(item) && item.id === entryId && !item.approval,
    )
    if (!target) {
      throw new PreviewError('not_found')
    }
    const attachmentCount = countQueuedAttachments(target)

    if (this.inFlightUndo.has(sessionId) || this.inFlightSend.has(sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.inFlightUndo.add(sessionId)
    try {
      await this.context.port.request('sessions.unqueue', {
        sessionId,
        itemId: entryId,
        holdForUndo: true,
      })
      if (this.closed) throw new PreviewError('request_failed')

      // Re-verify row ownership after awaiting the host so a session switch or rebind
      // never attaches an undo handle to the wrong row.
      let rebound = false
      try {
        const after = this.resolveBoundSession(rowId)
        rebound = after.sessionId !== sessionId
      } catch {
        rebound = true
      }
      if (rebound) {
        const previous = this.heldBySession.get(sessionId)
        if (previous) {
          this.detachHeld(previous)
        }
        await this.releaseDiscardedOnHost(rowId, sessionId, entryId)
        throw new PreviewError('conflict')
      }

      // Replacing any earlier held removal for this session matches host semantics:
      // sessions.unqueue(..., holdForUndo: true) already finalized the prior hold.
      const previous = this.heldBySession.get(sessionId)
      if (previous) {
        this.detachHeld(previous)
      }

      const createdAt = this.now()
      const handle = randomBytes(24).toString('hex')
      const held: HeldQueueUndo = {
        handle,
        rowId,
        sessionId,
        itemId: entryId,
        attachmentCount,
        createdAt,
        expiresAt: createdAt + this.windowMs,
        timer: null,
      }
      this.heldByHandle.set(handle, held)
      this.heldBySession.set(sessionId, held)
      this.armTimer(held, this.windowMs)

      return {
        kind: 'removed',
        handle,
        windowMs: this.windowMs,
        attachmentCount,
      }
    } catch (error: unknown) {
      throw new PreviewError(mapHostError(error, 'unqueue_failed'))
    } finally {
      this.inFlightUndo.delete(sessionId)
    }
  }

  private async handleRestore(rowId: number, handle: string): Promise<WireQueueundoResponse> {
    const stored = this.heldByHandle.get(handle)
    if (!stored) {
      throw new PreviewError('not_found')
    }
    if (stored.rowId !== rowId) {
      throw new PreviewError('conflict')
    }
    if (this.now() >= stored.expiresAt) {
      await this.expireAndDiscardOnHost(stored)
      throw new PreviewError('not_found')
    }

    let bound: { sessionId: string; view: SessionView }
    try {
      bound = this.resolveBoundSession(rowId)
    } catch (error: unknown) {
      if (
        error instanceof PreviewError &&
        (error.code === 'session_closed' || error.code === 'conflict')
      ) {
        await this.expireAndDiscardOnHost(stored)
      }
      throw error
    }
    if (bound.sessionId !== stored.sessionId) {
      await this.expireAndDiscardOnHost(stored)
      throw new PreviewError('conflict')
    }

    if (this.inFlightUndo.has(stored.sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.inFlightUndo.add(stored.sessionId)
    if (stored.timer) {
      clearTimeout(stored.timer)
      stored.timer = null
    }
    let settled = false
    try {
      const result = await this.context.port.request('sessions.restoreUnqueued', {
        sessionId: stored.sessionId,
        itemId: stored.itemId,
      })
      if (this.closed) throw new PreviewError('request_failed')
      const restored = isRecord(result) && result.restored === true
      settled = true
      this.detachHeld(stored)
      return {
        kind: 'restored',
        handle,
        restored,
      }
    } catch (error: unknown) {
      const code = mapHostError(error, 'unqueue_failed')
      if (PERMANENT_RESTORE_ERRORS.has(code)) {
        settled = true
        this.detachHeld(stored)
      }
      throw new PreviewError(code)
    } finally {
      this.inFlightUndo.delete(stored.sessionId)
      if (!settled && !this.closed && this.heldByHandle.get(handle) === stored) {
        const remaining = stored.expiresAt - this.now()
        if (remaining > 0) {
          this.armTimer(stored, remaining)
        } else {
          void this.expireAndDiscardOnHost(stored)
        }
      }
    }
  }

  private async handleDiscard(rowId: number, handle?: string): Promise<WireQueueundoResponse> {
    let stored: HeldQueueUndo | undefined
    if (handle !== undefined) {
      stored = this.heldByHandle.get(handle)
      if (!stored) {
        return { kind: 'discarded', handle, discarded: false }
      }
      if (stored.rowId !== rowId) {
        throw new PreviewError('conflict')
      }
      if (this.context.session(rowId) !== stored.sessionId) {
        await this.expireAndDiscardOnHost(stored)
        throw new PreviewError('conflict')
      }
    } else {
      const { sessionId } = this.resolveBoundSession(rowId)
      const candidate = this.heldBySession.get(sessionId)
      if (!candidate || candidate.rowId !== rowId) {
        return { kind: 'discarded', discarded: false }
      }
      stored = candidate
    }

    if (this.inFlightUndo.has(stored.sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.inFlightUndo.add(stored.sessionId)
    if (stored.timer) {
      clearTimeout(stored.timer)
      stored.timer = null
    }
    try {
      await this.context.port.request('sessions.discardUnqueued', {
        sessionId: stored.sessionId,
        itemId: stored.itemId,
      })
      if (this.closed) throw new PreviewError('request_failed')
      this.detachHeld(stored)
      return {
        kind: 'discarded',
        handle: stored.handle,
        discarded: true,
      }
    } catch (error: unknown) {
      const code = mapHostError(error, 'unqueue_failed')
      if (code === 'not_found' || code === 'session_closed') {
        this.detachHeld(stored)
      } else if (!this.closed && this.heldByHandle.get(stored.handle) === stored) {
        const remaining = stored.expiresAt - this.now()
        if (remaining > 0) {
          this.armTimer(stored, remaining)
        } else {
          this.detachHeld(stored)
        }
      }
      throw new PreviewError(code)
    } finally {
      this.inFlightUndo.delete(stored.sessionId)
    }
  }
}
