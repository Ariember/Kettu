// Live queue-undo service for GPUI --live mode. Verifies current row binding and
// queue membership via ServiceContext.recoverySession, keeps the host itemId and
// sessionId inside Node behind an expiring opaque handle, and delegates solely to
// sessions.unqueue(holdForUndo: true), sessions.restoreUnqueued, and sessions.discardUnqueued.
import { randomBytes } from 'node:crypto'
import type { HostEvent } from '@shared/agent-host'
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

export interface WireQueueundoExpiredEvent {
  kind: 'expired'
  handle: string
}

type QueueundoServiceContext = ServiceContext & {
  recoverySession?(id: number): SessionView | undefined
}

type ParsedRequest =
  | { action: 'remove'; entry: string }
  | { action: 'restore'; handle: string }
  | { action: 'discard'; handle?: string }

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
  private readonly inFlight = new Set<string>()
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
      return
    }
    if (
      event.type === 'session.summary' &&
      isRecord(event.summary) &&
      typeof event.summary.id === 'string' &&
      event.summary.archivedAt != null
    ) {
      this.expireSessionLocal(event.summary.id)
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
    this.inFlight.clear()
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

  private emitExpired(entry: HeldQueueUndo): void {
    if (this.closed) return
    const payload: WireQueueundoExpiredEvent = { kind: 'expired', handle: entry.handle }
    try {
      this.context.emit(entry.rowId, payload)
    } catch {
      // Ignore emit failures during teardown.
    }
  }

  private expireSessionLocal(sessionId: string): void {
    const entry = this.heldBySession.get(sessionId)
    if (!entry) return
    this.detachHeld(entry)
    this.emitExpired(entry)
  }

  private expireAndDiscardOnHost(entry: HeldQueueUndo): void {
    if (this.heldByHandle.get(entry.handle) !== entry) return
    if (this.inFlight.has(entry.sessionId)) return
    this.detachHeld(entry)
    this.emitExpired(entry)
    if (this.closed) return
    void this.context.port
      .request('sessions.discardUnqueued', {
        sessionId: entry.sessionId,
        itemId: entry.itemId,
      })
      .catch(() => {
        // Host also enforces its own safety ceiling for held removals.
      })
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
        this.expireAndDiscardOnHost(entry)
      },
      Math.max(0, delayMs),
    )
    timer.unref?.()
    entry.timer = timer
  }

  private pruneExpired(): void {
    const current = this.now()
    for (const entry of [...this.heldByHandle.values()]) {
      if (current >= entry.expiresAt && !this.inFlight.has(entry.sessionId)) {
        this.expireAndDiscardOnHost(entry)
      }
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

    if (this.inFlight.has(sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.inFlight.add(sessionId)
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
        void this.context.port
          .request('sessions.discardUnqueued', { sessionId, itemId: entryId })
          .catch(() => {})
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
      this.inFlight.delete(sessionId)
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
      this.expireAndDiscardOnHost(stored)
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
        this.expireAndDiscardOnHost(stored)
      }
      throw error
    }
    if (bound.sessionId !== stored.sessionId) {
      this.expireAndDiscardOnHost(stored)
      throw new PreviewError('conflict')
    }

    if (this.inFlight.has(stored.sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.inFlight.add(stored.sessionId)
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
      this.inFlight.delete(stored.sessionId)
      if (!settled && !this.closed && this.heldByHandle.get(handle) === stored) {
        const remaining = stored.expiresAt - this.now()
        if (remaining > 0) {
          this.armTimer(stored, remaining)
        } else {
          this.expireAndDiscardOnHost(stored)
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
        this.expireAndDiscardOnHost(stored)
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

    if (this.inFlight.has(stored.sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.inFlight.add(stored.sessionId)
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
      this.inFlight.delete(stored.sessionId)
    }
  }
}
