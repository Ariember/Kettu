// Live session reminders service for GPUI --live mode (`reminders.*`).
// Validates all wire requests, maps conflict reasons (`reminder_handled` / `reminder_changed`)
// with any conflicting reminder payload, forwards `reminder.changed` host push events, and
// degrades cleanly on older remote hosts returning `unknown_method`.
import type { HostEvent } from '@shared/agent-host'
import { portErrorCode } from '@shared/port-rpc'
import {
  REMINDER_CHANGED,
  REMINDER_HANDLED,
  REMINDER_LIMITS,
  parseSessionReminder,
  pickedMoment,
  wallTime,
  type ExpectedReminder,
  type SessionReminder,
  type SessionReminderHow,
  type SetReminderParams,
} from '@shared/session-reminders'
import { cutText } from '@shared/whole-text'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_NOTE_INPUT_CHARS = 1_000
const MAX_LAST_REPLY_CHARS = 2_000
const LIST_KEYS = new Set(['action', 'cursor'])
const SET_KEYS = new Set(['action', 'sessionId', 'at', 'wall', 'note', 'id', 'expected'])
const EXPECTED_KEYS = new Set(['at', 'wall', 'note'])
const COMPLETE_KEYS = new Set(['action', 'sessionId', 'id', 'how'])
const LAST_REPLY_KEYS = new Set(['action', 'sessionId'])
const UNDO_KEYS = new Set(['action', 'sessionId', 'id', 'updatedAt'])

type ParsedRequest =
  | { action: 'list'; cursor: string | null }
  | ({ action: 'set' } & SetReminderParams)
  | { action: 'cancel'; sessionId: string; id: string; updatedAt: number }
  | { action: 'complete'; sessionId: string; id: string; how: SessionReminderHow }
  | { action: 'lastReply'; sessionId: string }
  | { action: 'undo'; sessionId: string; id: string; updatedAt: number }

export type WireReminderConflictReason =
  typeof REMINDER_HANDLED | typeof REMINDER_CHANGED | 'unsupported'

export interface WireRemindersListResult {
  action: 'list'
  supported: boolean
  reminders: SessionReminder[]
  nextCursor?: string | null
}

export interface WireRemindersSetResult {
  action: 'set'
  ok: boolean
  reminder?: SessionReminder
  reason?: WireReminderConflictReason
}

export interface WireRemindersCancelResult {
  action: 'cancel'
  ok: boolean
  cancelled: { id: string; updatedAt: number } | null
  reason?: 'unsupported'
}

export interface WireRemindersCompleteResult {
  action: 'complete'
  ok: boolean
  reminder?: SessionReminder
  reason?: 'unsupported'
}

export interface WireRemindersLastReplyResult {
  action: 'lastReply'
  sessionId: string
  supported: boolean
  text: string | null
}

export interface WireRemindersUndoResult {
  action: 'undo'
  ok: boolean
  reminder: SessionReminder | null
  reason?: typeof REMINDER_HANDLED | 'unsupported'
}

export interface WireReminderChangedEvent {
  event: 'changed'
  reminder?: SessionReminder
  removedId?: string
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasForbiddenMultilineChars(value: string): boolean {
  // eslint-disable-next-line no-control-regex
  return /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u.test(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseId(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > REMINDER_LIMITS.maxIdChars || hasControlOrSurrogate(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parsePositiveTime(value: unknown): number {
  if (typeof value !== 'number' || !Number.isFinite(value) || value <= 0) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalWall(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string' || wallTime(value) === null) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalNote(value: unknown): string | undefined {
  if (value === undefined) return undefined
  if (
    typeof value !== 'string' ||
    value.length > MAX_NOTE_INPUT_CHARS ||
    hasForbiddenMultilineChars(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalExpected(value: unknown): ExpectedReminder | null | undefined {
  if (value === undefined) return undefined
  if (value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  checkAllowedKeys(value, EXPECTED_KEYS)
  const at = parsePositiveTime(value.at)
  const wall = parseOptionalWall(value.wall)
  const note = parseOptionalNote(value.note)
  return {
    at,
    ...(wall !== undefined ? { wall } : {}),
    ...(note !== undefined ? { note } : {}),
  }
}

function projectReminder(raw: unknown): SessionReminder | null {
  const parsed = parseSessionReminder(raw)
  if (!parsed) return null
  if (hasControlOrSurrogate(parsed.id) || hasControlOrSurrogate(parsed.sessionId)) return null
  if (parsed.note !== undefined && hasControlOrSurrogate(parsed.note)) return null
  return parsed
}

function sanitizeLastReply(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  // eslint-disable-next-line no-control-regex
  const cleaned = raw.replace(/[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/gu, '').trim()
  if (!cleaned) return null
  return cleaned.length > MAX_LAST_REPLY_CHARS
    ? `${cutText(cleaned, MAX_LAST_REPLY_CHARS)}…`
    : cleaned
}

function isUnsupportedMethodError(error: unknown): boolean {
  const code = portErrorCode(error)
  return code === 'unknown_method' || code === 'unsupported'
}

function conflictData(error: unknown): { reason?: string; reminder?: SessionReminder } | null {
  if (portErrorCode(error) !== 'conflict') return null
  if (typeof error !== 'object' || error === null || !('data' in error)) return null
  const data = (error as { data?: unknown }).data
  if (!isRecord(data)) return null
  const reason = typeof data.reason === 'string' ? data.reason : undefined
  const reminder =
    data.reminder !== undefined ? (projectReminder(data.reminder) ?? undefined) : undefined
  return { ...(reason ? { reason } : {}), ...(reminder ? { reminder } : {}) }
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  const code = portErrorCode(error)
  if (code === 'conflict') return 'conflict'
  if (code === 'not_found') return 'not_found'
  if (code === 'invalid_params') return 'invalid_request'
  if (code === 'restricted') return 'operation_restricted'
  if (code === 'agent_unavailable') return 'agent_unavailable'
  if (code === 'auth_required') return 'auth_required'
  return toSafeErrorCode(error, fallback)
}

export class RemindersService {
  private closing = false
  private unsupported = false
  private versionedCancel = false
  private listGeneration = 0
  private nextCursor: string | null = null
  private legacyList: { items: unknown[]; offset: number } | null = null

  constructor(private readonly ctx: ServiceContext) {}

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    switch (data.action) {
      case 'list':
        checkAllowedKeys(data, LIST_KEYS)
        return { action: 'list', cursor: data.cursor === undefined ? null : parseId(data.cursor) }
      case 'set': {
        checkAllowedKeys(data, SET_KEYS)
        const sessionId = parseId(data.sessionId)
        const at = parsePositiveTime(data.at)
        const wall = parseOptionalWall(data.wall)
        const note = parseOptionalNote(data.note)
        const id = data.id === undefined ? undefined : parseId(data.id)
        const expected = parseOptionalExpected(data.expected)
        return {
          action: 'set',
          sessionId,
          at,
          ...(wall !== undefined ? { wall } : {}),
          ...(note !== undefined ? { note } : {}),
          ...(id !== undefined ? { id } : {}),
          ...(expected !== undefined ? { expected } : {}),
        }
      }
      case 'complete': {
        checkAllowedKeys(data, COMPLETE_KEYS)
        const sessionId = parseId(data.sessionId)
        const id = parseId(data.id)
        if (data.how !== 'opened' && data.how !== 'done') {
          throw new PreviewError('invalid_request')
        }
        return { action: 'complete', sessionId, id, how: data.how }
      }
      case 'lastReply':
        checkAllowedKeys(data, LAST_REPLY_KEYS)
        return { action: 'lastReply', sessionId: parseId(data.sessionId) }
      case 'cancel':
      case 'undo':
        checkAllowedKeys(data, UNDO_KEYS)
        return {
          action: data.action,
          sessionId: parseId(data.sessionId),
          id: parseId(data.id),
          updatedAt: parsePositiveTime(data.updatedAt),
        }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private async list(cursor: string | null): Promise<WireRemindersListResult> {
    if (cursor !== null && cursor !== this.nextCursor) throw new PreviewError('invalid_request')
    const generation = ++this.listGeneration
    this.nextCursor = null
    if (cursor === null) this.legacyList = null
    let raw: unknown[]
    if (!this.legacyList) {
      const result = await this.ctx.port
        .request('reminders.list', { cursor })
        .catch((error: unknown) => {
          // Older hosts take no parameters and return one full snapshot.
          if (cursor !== null || portErrorCode(error) !== 'invalid_params') throw error
          return this.ctx.port.request('reminders.list', {})
        })
      if (this.closing || generation !== this.listGeneration || !Array.isArray(result?.reminders)) {
        throw new PreviewError('request_failed')
      }
      this.versionedCancel = result.versionedCancel === true
      raw = result.reminders
      if (result.nextCursor === undefined) {
        this.legacyList = { items: raw, offset: 0 }
      } else {
        if (
          raw.length > REMINDER_LIMITS.pageSize ||
          (result.nextCursor !== null && (result.nextCursor === cursor || !raw.length))
        )
          throw new PreviewError('request_failed')
        this.nextCursor = result.nextCursor === null ? null : parseId(result.nextCursor)
      }
    } else {
      raw = this.legacyList.items
    }
    if (this.legacyList) {
      const page = this.legacyList
      const end = page.offset + REMINDER_LIMITS.pageSize
      raw = page.items.slice(page.offset, end)
      if (end < page.items.length) {
        page.offset = end
        this.nextCursor = `legacy-${generation}`
      } else this.legacyList = null
    }
    const reminders: SessionReminder[] = []
    const seen = new Set<string>()
    for (const entry of raw) {
      const item = projectReminder(entry)
      if (!item || seen.has(item.id)) continue
      seen.add(item.id)
      reminders.push(item)
    }
    return { action: 'list', supported: true, reminders, nextCursor: this.nextCursor }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)

    if (this.unsupported) {
      return this.unsupportedResponse(req)
    }

    try {
      switch (req.action) {
        case 'list':
          return await this.list(req.cursor)

        case 'set': {
          // Only a local workspace shares the picker's time zone with this adapter.
          const moment =
            req.wall && !this.ctx.remoteWorkspace
              ? pickedMoment(req.wall, req.expected ?? undefined)
              : req
          if (!moment) throw new PreviewError('invalid_request')
          const params: SetReminderParams = {
            sessionId: req.sessionId,
            at: moment.at,
            ...(moment.wall !== undefined ? { wall: moment.wall } : {}),
            ...(req.note !== undefined ? { note: req.note } : {}),
            ...(req.id !== undefined ? { id: req.id } : {}),
            ...(req.expected !== undefined ? { expected: req.expected } : {}),
          }
          const result = await this.ctx.port.request('reminders.set', params)
          const reminder = projectReminder(result?.reminder)
          if (!reminder) throw new PreviewError('request_failed')
          const response: WireRemindersSetResult = {
            action: 'set',
            ok: true,
            reminder,
          }
          return response
        }

        case 'cancel': {
          if (this.ctx.remoteWorkspace && !this.versionedCancel) {
            throw new PreviewError('unsupported_version')
          }
          const result = await this.ctx.port.request('reminders.cancel', {
            sessionId: req.sessionId,
            id: req.id,
            updatedAt: req.updatedAt,
          })
          let cancelled: { id: string; updatedAt: number } | null = null
          if (result?.cancelled !== null) {
            if (!isRecord(result.cancelled)) throw new PreviewError('request_failed')
            const id = parseId(result.cancelled.id)
            const updatedAt = parsePositiveTime(result.cancelled.updatedAt)
            if (id !== req.id || updatedAt <= req.updatedAt)
              throw new PreviewError('request_failed')
            cancelled = { id, updatedAt }
          }
          const response: WireRemindersCancelResult = {
            action: 'cancel',
            ok: true,
            cancelled,
          }
          return response
        }

        case 'complete': {
          const result = await this.ctx.port.request('reminders.complete', {
            sessionId: req.sessionId,
            id: req.id,
            how: req.how,
          })
          const reminder = projectReminder(result?.reminder)
          if (!reminder) throw new PreviewError('request_failed')
          const response: WireRemindersCompleteResult = {
            action: 'complete',
            ok: true,
            reminder,
          }
          return response
        }

        case 'lastReply': {
          const result = await this.ctx.port.request('reminders.lastReply', {
            sessionId: req.sessionId,
          })
          const response: WireRemindersLastReplyResult = {
            action: 'lastReply',
            sessionId: req.sessionId,
            supported: true,
            text: sanitizeLastReply(result?.text),
          }
          return response
        }

        case 'undo': {
          const result = await this.ctx.port.request('reminders.undo', {
            sessionId: req.sessionId,
            id: req.id,
            updatedAt: req.updatedAt,
          })
          const reminder =
            result?.reminder === null || result?.reminder === undefined
              ? null
              : projectReminder(result.reminder)
          if (result?.reminder !== null && result?.reminder !== undefined && !reminder) {
            throw new PreviewError('request_failed')
          }
          const response: WireRemindersUndoResult = {
            action: 'undo',
            ok: true,
            reminder,
          }
          return response
        }
      }
    } catch (error) {
      if (isUnsupportedMethodError(error)) {
        this.unsupported = true
        return this.unsupportedResponse(req)
      }
      const conflict = conflictData(error)
      if (req.action === 'set' && conflict) {
        if (conflict.reason === REMINDER_HANDLED) {
          const response: WireRemindersSetResult = {
            action: 'set',
            ok: false,
            reason: REMINDER_HANDLED,
          }
          return response
        }
        if (conflict.reason === REMINDER_CHANGED) {
          const response: WireRemindersSetResult = {
            action: 'set',
            ok: false,
            reason: REMINDER_CHANGED,
            ...(conflict.reminder ? { reminder: conflict.reminder } : {}),
          }
          return response
        }
      }
      if (req.action === 'undo' && conflict?.reason === REMINDER_HANDLED) {
        const response: WireRemindersUndoResult = {
          action: 'undo',
          ok: false,
          reminder: null,
          reason: REMINDER_HANDLED,
        }
        return response
      }
      throw new PreviewError(mapHostError(error, 'request_failed'))
    }
  }

  private unsupportedResponse(req: ParsedRequest): unknown {
    switch (req.action) {
      case 'list':
        return {
          action: 'list',
          supported: false,
          reminders: [],
        } satisfies WireRemindersListResult
      case 'set':
        return {
          action: 'set',
          ok: false,
          reason: 'unsupported',
        } satisfies WireRemindersSetResult
      case 'cancel':
        return {
          action: 'cancel',
          ok: false,
          cancelled: null,
          reason: 'unsupported',
        } satisfies WireRemindersCancelResult
      case 'complete':
        return {
          action: 'complete',
          ok: false,
          reason: 'unsupported',
        } satisfies WireRemindersCompleteResult
      case 'lastReply':
        return {
          action: 'lastReply',
          sessionId: req.sessionId,
          supported: false,
          text: null,
        } satisfies WireRemindersLastReplyResult
      case 'undo':
        return {
          action: 'undo',
          ok: false,
          reminder: null,
          reason: 'unsupported',
        } satisfies WireRemindersUndoResult
    }
  }

  receive(event: HostEvent): void {
    if (this.closing || event.type !== 'reminder.changed') return
    if (event.storageWarning === true) {
      this.ctx.emit(0, { event: 'storageWarning' })
      return
    }
    const reminder =
      event.reminder !== undefined ? (projectReminder(event.reminder) ?? undefined) : undefined
    let removedId: string | undefined
    if (typeof event.removedId === 'string') {
      const trimmed = event.removedId.trim()
      if (
        trimmed &&
        trimmed.length <= REMINDER_LIMITS.maxIdChars &&
        !hasControlOrSurrogate(trimmed)
      ) {
        removedId = trimmed
      }
    }
    if (!reminder && !removedId) return
    const payload: WireReminderChangedEvent = {
      event: 'changed',
      ...(reminder ? { reminder } : {}),
      ...(removedId ? { removedId } : {}),
    }
    this.ctx.emit(0, payload)
  }

  async close(): Promise<void> {
    this.closing = true
    this.legacyList = null
    this.nextCursor = null
  }
}
