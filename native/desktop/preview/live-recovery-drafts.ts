// Non-destructive returned-draft preview and confirmed dismiss helper for
// RecoveryService. Uses only `sessions.previewReturned` and
// `sessions.dismissReturned` (never `sessions.takeReturned`).
import type { HostEvent, ReturnedPreview } from '@shared/agent-host'
import { redactLogText } from '@shared/log/process-log'
import { REDACTED } from '@shared/log/redact'
import { PortRequestError } from '@shared/port-rpc'
import type { SessionView } from '@shared/thread'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export const MAX_RETURNED_DRAFTS = 8
export const MAX_RETURNED_TEXT_UNITS = 65_536
const MAX_HANDLE_CHARS = 64

const PREVIEW_KEYS = new Set(['action', 'scope'])
const DISMISS_KEYS = new Set(['action', 'scope', 'handle', 'at', 'revision', 'confirmed'])

const HANDLE_PATTERN = /^rd_[0-9]+$/
const HOST_KEY_PATTERN = /^[A-Za-z0-9_-]{1,64}$/

export type ReturnedScope = 'session' | 'draft'
export type ReturnedDraftKind = 'text' | 'unsupported' | 'sensitive'

export interface WireReturnedDraft {
  handle: string
  at: number
  kind: ReturnedDraftKind
  text: string | null
}

export interface WireReturnedPreviewResult {
  action: 'returnedPreview'
  scope: ReturnedScope
  revision: number
  supported: boolean
  drafts: WireReturnedDraft[]
  more: boolean
}

export interface WireReturnedDismissResult {
  action: 'returnedDismiss'
  scope: ReturnedScope
  handle: string
  at: number
  dismissed: boolean
}

export interface WireReturnedChangedEvent {
  event: 'returnedChanged'
  scope: ReturnedScope
}

export type ReturnedRecoveryResult = WireReturnedPreviewResult | WireReturnedDismissResult

interface RestorableEntry {
  key: string
  at: number
}

interface RowPreviewSnapshot {
  scope: ReturnedScope
  sessionId: string | null
  revision: number
  stale: boolean
  restorable: Map<string, RestorableEntry>
  blockedHandles: Set<string>
}

type ParsedReturnedRequest =
  | { action: 'returnedPreview'; scope: ReturnedScope }
  | {
      action: 'returnedDismiss'
      scope: ReturnedScope
      handle: string
      at: number
      revision: number
    }

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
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

function isValidTimestamp(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0
}

function isPositiveSafeInt(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 1
}

function isScope(value: unknown): value is ReturnedScope {
  return value === 'session' || value === 'draft'
}

function isPreviewErrorLike(error: unknown): error is { code: SafeErrorCode } {
  if (error instanceof PreviewError) return true
  return (
    error instanceof Error &&
    error.name === 'PreviewError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function isSessionNotStartedError(error: unknown): boolean {
  return isPreviewErrorLike(error) && error.code === 'session_not_started'
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function isUnsupportedMethodError(error: unknown): boolean {
  if (!isPortRequestErrorLike(error)) return false
  return error.code === 'unknown_method' || error.code === 'unsupported'
}

function mapReturnedHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (isPreviewErrorLike(error)) return error.code
  if (isUnsupportedMethodError(error)) return 'operation_restricted'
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

function isValidHostKey(key: unknown): key is string {
  return typeof key === 'string' && HOST_KEY_PATTERN.test(key)
}

function isValidRestorableText(text: unknown): text is string {
  return (
    typeof text === 'string' &&
    text.length > 0 &&
    text.length <= MAX_RETURNED_TEXT_UNITS &&
    !text.includes('\0')
  )
}

function isSensitiveText(text: string): boolean {
  const redacted = redactLogText(text)
  return redacted !== text || text.includes(REDACTED)
}

function isRecoverableOrigin(origin: SessionView['origin'] | undefined): boolean {
  return origin === undefined || origin === 'user' || origin === 'bot_main'
}

export function isReturnedDraftAction(data: unknown): boolean {
  if (!isRecord(data)) return false
  return data.action === 'returnedPreview' || data.action === 'returnedDismiss'
}

function parseReturnedRequest(data: unknown): ParsedReturnedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  if (action === 'returnedPreview') {
    checkAllowedKeys(data, PREVIEW_KEYS)
    if (!isScope(data.scope)) throw new PreviewError('invalid_request')
    return { action: 'returnedPreview', scope: data.scope }
  }
  if (action === 'returnedDismiss') {
    checkAllowedKeys(data, DISMISS_KEYS)
    if (!isScope(data.scope)) throw new PreviewError('invalid_request')
    if (
      typeof data.handle !== 'string' ||
      data.handle.length === 0 ||
      data.handle.length > MAX_HANDLE_CHARS ||
      !HANDLE_PATTERN.test(data.handle)
    ) {
      throw new PreviewError('invalid_request')
    }
    if (!isValidTimestamp(data.at) || !isPositiveSafeInt(data.revision)) {
      throw new PreviewError('invalid_request')
    }
    if (data.confirmed !== true) {
      throw new PreviewError('operation_restricted')
    }
    return {
      action: 'returnedDismiss',
      scope: data.scope,
      handle: data.handle,
      at: data.at,
      revision: data.revision,
    }
  }
  throw new PreviewError('invalid_request')
}

export class ReturnedDraftsController {
  private readonly snapshots = new Map<number, RowPreviewSnapshot>()
  private readonly inFlightPreview = new Map<
    number,
    { scope: ReturnedScope; sessionId: string | null; invalidated: boolean }
  >()
  private readonly handles = new Map<string, string>()
  private readonly inFlightDismiss = new Set<string>()
  private nextHandle = 0
  private nextRevision = 0
  private hostUnsupported = false
  private closed = false

  constructor(private readonly context: ServiceContext) {}

  // Only `PreviewError('session_not_started')` denotes an unbound draft row.
  // Any other failure propagates so real errors are never mistaken for a draft.
  private resolveBoundSession(rowId: number): string | undefined {
    try {
      const key = this.context.session(rowId)
      if (typeof key !== 'string' || !key) {
        throw new PreviewError('request_failed')
      }
      return key
    } catch (error: unknown) {
      if (isSessionNotStartedError(error)) return undefined
      throw new PreviewError(mapReturnedHostError(error, 'request_failed'))
    }
  }

  private probeBoundSessionForEvent(
    rowId: number,
  ): { status: 'bound'; sessionId: string } | { status: 'unbound' } | { status: 'error' } {
    try {
      const key = this.context.session(rowId)
      return typeof key === 'string' && key.length > 0
        ? { status: 'bound', sessionId: key }
        : { status: 'error' }
    } catch (error: unknown) {
      return isSessionNotStartedError(error) ? { status: 'unbound' } : { status: 'error' }
    }
  }

  private isUnboundDraftRowForEvent(rowId: number): boolean {
    if (this.probeBoundSessionForEvent(rowId).status !== 'unbound') return false
    try {
      if (this.context.sessionDirectory.rowKey(rowId) !== undefined) return false
      if (this.context.recoverySession?.(rowId) !== undefined) return false
      return true
    } catch {
      return false
    }
  }

  private resolveTarget(rowId: number, scope: ReturnedScope): string | null {
    if (scope === 'draft') {
      if (this.resolveBoundSession(rowId) !== undefined) {
        throw new PreviewError('conflict')
      }
      if (this.context.sessionDirectory.rowKey(rowId) !== undefined) {
        throw new PreviewError('conflict')
      }
      if (this.context.recoverySession?.(rowId) !== undefined) {
        throw new PreviewError('conflict')
      }
      return null
    }

    const sessionId = this.resolveBoundSession(rowId)
    if (!sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    const summary = this.context.sessionDirectory.get(sessionId)
    if (summary) {
      if (summary.archivedAt != null) throw new PreviewError('session_closed')
      if (summary.child) throw new PreviewError('operation_restricted')
    }
    if (typeof this.context.recoverySession === 'function') {
      const view = this.context.recoverySession(rowId)
      if (!view) throw new PreviewError('session_not_started')
      if (view.id !== sessionId) throw new PreviewError('conflict')
      if (!isRecoverableOrigin(view.origin) || view.parentId != null) {
        throw new PreviewError('operation_restricted')
      }
    }
    return sessionId
  }

  private handleFor(sessionId: string | null, key: string): string {
    const composite = `${sessionId ?? '__draft__'}\0${key}`
    let handle = this.handles.get(composite)
    if (!handle) {
      this.nextHandle += 1
      handle = `rd_${this.nextHandle}`
      this.handles.set(composite, handle)
    }
    return handle
  }

  async handle(rowId: number, data: unknown): Promise<ReturnedRecoveryResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const request = parseReturnedRequest(data)
    const sessionId = this.resolveTarget(rowId, request.scope)

    if (request.action === 'returnedPreview') {
      return await this.preview(rowId, request.scope, sessionId)
    }
    return await this.dismiss(rowId, request, sessionId)
  }

  private async preview(
    rowId: number,
    scope: ReturnedScope,
    sessionId: string | null,
  ): Promise<WireReturnedPreviewResult> {
    if (this.hostUnsupported) {
      const revision = ++this.nextRevision
      this.snapshots.set(rowId, {
        scope,
        sessionId,
        revision,
        stale: false,
        restorable: new Map(),
        blockedHandles: new Set(),
      })
      return {
        action: 'returnedPreview',
        scope,
        revision,
        supported: false,
        drafts: [],
        more: false,
      }
    }

    const flight = { scope, sessionId, invalidated: false }
    this.inFlightPreview.set(rowId, flight)
    let raw: ReturnedPreview
    try {
      raw = await this.context.port.request('sessions.previewReturned', { sessionId })
    } catch (error: unknown) {
      if (isUnsupportedMethodError(error)) {
        this.hostUnsupported = true
        const revision = ++this.nextRevision
        this.snapshots.set(rowId, {
          scope,
          sessionId,
          revision,
          stale: false,
          restorable: new Map(),
          blockedHandles: new Set(),
        })
        return {
          action: 'returnedPreview',
          scope,
          revision,
          supported: false,
          drafts: [],
          more: false,
        }
      }
      throw new PreviewError(mapReturnedHostError(error, 'request_failed'))
    } finally {
      if (this.inFlightPreview.get(rowId) === flight) {
        this.inFlightPreview.delete(rowId)
      }
    }

    if (this.closed) throw new PreviewError('request_failed')
    // Re-verify row binding after awaiting host so a concurrent row switch cannot poison cache.
    const currentTarget = this.resolveTarget(rowId, scope)
    if (currentTarget !== sessionId) {
      throw new PreviewError('conflict')
    }

    if (!isRecord(raw) || !Array.isArray(raw.drafts) || typeof raw.more !== 'boolean') {
      throw new PreviewError('request_failed')
    }

    const drafts: WireReturnedDraft[] = []
    const restorable = new Map<string, RestorableEntry>()
    const blockedHandles = new Set<string>()
    const seenKeys = new Set<string>()
    let truncated = false

    for (const item of raw.drafts) {
      if (drafts.length >= MAX_RETURNED_DRAFTS) {
        truncated = true
        break
      }
      if (!isRecord(item) || !isValidHostKey(item.key) || !isValidTimestamp(item.at)) {
        continue
      }
      if (seenKeys.has(item.key)) continue
      seenKeys.add(item.key)

      const handle = this.handleFor(sessionId, item.key)
      if (item.text === null) {
        blockedHandles.add(handle)
        drafts.push({ handle, at: item.at, kind: 'unsupported', text: null })
      } else if (!isValidRestorableText(item.text)) {
        blockedHandles.add(handle)
        drafts.push({ handle, at: item.at, kind: 'unsupported', text: null })
      } else if (isSensitiveText(item.text)) {
        blockedHandles.add(handle)
        drafts.push({ handle, at: item.at, kind: 'sensitive', text: null })
      } else {
        restorable.set(handle, { key: item.key, at: item.at })
        drafts.push({ handle, at: item.at, kind: 'text', text: item.text })
      }
    }

    const revision = ++this.nextRevision
    this.snapshots.set(rowId, {
      scope,
      sessionId,
      revision,
      stale: flight.invalidated,
      restorable,
      blockedHandles,
    })

    if (flight.invalidated && !this.closed) {
      const notice: WireReturnedChangedEvent = { event: 'returnedChanged', scope }
      this.context.emit(rowId, notice)
    }

    return {
      action: 'returnedPreview',
      scope,
      revision,
      supported: true,
      drafts,
      more: raw.more || truncated,
    }
  }

  private async dismiss(
    rowId: number,
    request: Extract<ParsedReturnedRequest, { action: 'returnedDismiss' }>,
    sessionId: string | null,
  ): Promise<WireReturnedDismissResult> {
    if (this.hostUnsupported) {
      throw new PreviewError('operation_restricted')
    }
    const snapshot = this.snapshots.get(rowId)
    if (
      !snapshot ||
      snapshot.stale ||
      snapshot.scope !== request.scope ||
      snapshot.sessionId !== sessionId ||
      snapshot.revision !== request.revision
    ) {
      throw new PreviewError('conflict')
    }
    if (snapshot.blockedHandles.has(request.handle)) {
      throw new PreviewError('operation_restricted')
    }
    const entry = snapshot.restorable.get(request.handle)
    if (!entry || entry.at !== request.at) {
      throw new PreviewError('conflict')
    }

    const flightKey = `${sessionId ?? '__draft__'}\0${entry.key}`
    if (this.inFlightDismiss.has(flightKey)) {
      throw new PreviewError('session_busy')
    }
    this.inFlightDismiss.add(flightKey)
    try {
      const result = await this.context.port.request('sessions.dismissReturned', {
        sessionId,
        key: entry.key,
      })
      const dismissed = isRecord(result) && result.dismissed === true
      if (dismissed) {
        snapshot.restorable.delete(request.handle)
      } else {
        snapshot.stale = true
      }
      return {
        action: 'returnedDismiss',
        scope: request.scope,
        handle: request.handle,
        at: request.at,
        dismissed,
      }
    } catch (error: unknown) {
      if (isUnsupportedMethodError(error)) {
        this.hostUnsupported = true
        throw new PreviewError('operation_restricted')
      }
      throw new PreviewError(mapReturnedHostError(error, 'request_failed'))
    } finally {
      this.inFlightDismiss.delete(flightKey)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type !== 'session.returned' && event.type !== 'session.returnedCleared') return

    const targetSessionId = event.sessionId
    if (targetSessionId === null) {
      for (const [rowId, flight] of this.inFlightPreview) {
        if (flight.scope === 'draft' && this.isUnboundDraftRowForEvent(rowId)) {
          flight.invalidated = true
        }
      }
      for (const [rowId, snapshot] of this.snapshots) {
        if (snapshot.scope !== 'draft') continue
        if (!this.isUnboundDraftRowForEvent(rowId)) {
          this.snapshots.delete(rowId)
          continue
        }
        snapshot.stale = true
        const notice: WireReturnedChangedEvent = { event: 'returnedChanged', scope: 'draft' }
        this.context.emit(rowId, notice)
      }
      return
    }

    if (typeof targetSessionId !== 'string' || !targetSessionId) return
    if (!this.context.listed(targetSessionId)) return

    for (const [rowId, flight] of this.inFlightPreview) {
      if (flight.scope !== 'session' || flight.sessionId !== targetSessionId) continue
      const probe = this.probeBoundSessionForEvent(rowId)
      if (probe.status === 'bound' && probe.sessionId === targetSessionId) {
        flight.invalidated = true
      }
    }
    for (const [rowId, snapshot] of this.snapshots) {
      if (snapshot.scope !== 'session' || snapshot.sessionId !== targetSessionId) continue
      const probe = this.probeBoundSessionForEvent(rowId)
      if (probe.status !== 'bound' || probe.sessionId !== targetSessionId) {
        this.snapshots.delete(rowId)
        continue
      }
      snapshot.stale = true
      const notice: WireReturnedChangedEvent = { event: 'returnedChanged', scope: 'session' }
      this.context.emit(rowId, notice)
    }
  }

  close(): void {
    this.closed = true
    this.snapshots.clear()
    this.inFlightPreview.clear()
    this.handles.clear()
    this.inFlightDismiss.clear()
  }
}
