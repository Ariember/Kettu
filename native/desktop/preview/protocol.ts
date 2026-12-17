import path from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import { hunksOfDiff, structuredDiffToPatch } from '@shared/diff-hunks'
import { PortRequestError } from '@shared/port-rpc'
import type {
  AnyToolContent,
  DiffHunk,
  PendingPermission,
  PermissionKind,
  PermissionOption,
  QueuedPrompt,
  SessionStatus,
  SessionView,
  ThreadEntry,
  ThreadState,
  ToolEntry,
  UserContent,
} from '@shared/thread'
import { isToolContentDigest, toolContentItems } from '@shared/thread'
import type { WireRecords } from './records'
import type { WireRequestsPage } from './requests'
import { isSideOp, sideIdentifier, SIDE_TEXT, type SideRequest, type WireSideChat } from './side'
import { shownUsage } from '../../../src/renderer/src/features/session/composer/context-bar'
import { displayContext, displayUsage, type DisplayPlan } from './usage'
import { patchPreview, workingPath, type WireFileChange, type WireWorkingDiff } from './working'
export { displaySideChat } from './side'

export type RequestOp = AdapterRequest['op']

export type SafeErrorCode =
  | 'invalid_json'
  | 'invalid_request'
  | 'unsupported_version'
  | 'invalid_session_id'
  | 'unsupported_op'
  | 'unexpected_field'
  | 'missing_text'
  | 'empty_text'
  | 'text_too_long'
  | 'invalid_entry'
  | 'invalid_allow'
  | 'invalid_permission_request'
  | 'invalid_permission_option'
  | 'invalid_now'
  | 'invalid_token'
  | 'invalid_turn'
  | 'invalid_path'
  | 'session_not_started'
  | 'session_busy'
  | 'session_closed'
  | 'startup_timeout'
  | 'permission_not_pending'
  | 'permission_already_answered'
  | 'permission_option_missing'
  | 'permission_request_mismatch'
  | 'permission_unsupported'
  | 'agent_unavailable'
  | 'auth_required'
  | 'operation_restricted'
  | 'not_found'
  | 'conflict'
  | 'snapshot_failed'
  | 'page_failed'
  | 'watch_failed'
  | 'prompt_failed'
  | 'cancel_failed'
  | 'permission_failed'
  | 'queue_failed'
  | 'unqueue_failed'
  | 'sendnow_failed'
  | 'resume_failed'
  | 'host_start_failed'
  | 'profile_busy'
  | 'project_unavailable'
  | 'project_add_failed'
  | 'agent_check_failed'
  | 'create_failed'
  | 'retry_failed'
  | 'cleanup_failed'
  | 'request_failed'

export class PreviewError extends Error {
  constructor(readonly code: SafeErrorCode) {
    super(code)
    this.name = 'PreviewError'
  }
}

const PORT_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  already_answered: 'permission_already_answered',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
}

/**
 * Classifies an error into a fixed static code without reading free-form `error.message` text,
 * guaranteeing paths, environment values, and user prompts never leak.
 */
export function toSafeErrorCode(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (error instanceof PortRequestError) {
    if (
      error.code === 'not_found' &&
      typeof error.data === 'object' &&
      error.data !== null &&
      'reason' in error.data &&
      error.data.reason === 'already_answered'
    ) {
      return 'permission_already_answered'
    }
    return Object.hasOwn(PORT_ERROR_CODES, error.code) ? PORT_ERROR_CODES[error.code]! : fallback
  }
  return fallback
}

export type AdapterRequest =
  | SideRequest
  | { v: 1; op: 'prompt'; id: number; text: string }
  | { v: 1; op: 'cancel'; id: number }
  | { v: 1; op: 'permission'; id: number; entry: string; allow: boolean }
  | { v: 1; op: 'choose'; id: number; entry: string; request: string; option: string }
  | { v: 1; op: 'page'; id: number }
  | { v: 1; op: 'watch'; id: number }
  | { v: 1; op: 'requests'; id: number; token: number }
  | { v: 1; op: 'records'; id: number; token: number; turn: string }
  | { v: 1; op: 'workingdiff'; id: number; token: number; path: string }
  | { v: 1; op: 'context'; id: number }
  | { v: 1; op: 'queue'; id: number; text: string; now: boolean; token: number }
  | { v: 1; op: 'unqueue'; id: number; entry: string }
  | { v: 1; op: 'sendnow'; id: number; entry: string }
  | { v: 1; op: 'resume'; id: number }

type WirePermissionOption = Pick<
  PermissionOption,
  'id' | 'name' | 'kind' | 'description' | 'preferred' | 'note'
>

interface WireToolInfo {
  kind: ToolEntry['toolKind']
  status: ToolEntry['status']
  path: string | null
  changes: WireFileChange[]
}

export type WireMessage =
  | { kind: 'user' | 'assistant'; text: string }
  | { kind: 'tool'; title: string; body: string; info?: WireToolInfo }
  | {
      kind: 'permission'
      entry: string
      title: string
      detail: string
      approved: boolean | null
      request?: string
      options?: WirePermissionOption[]
      risk?: PendingPermission['risk']
      question?: string
      unsupported?: boolean
      result?: PermissionKind | 'cancelled' | 'withdrawn'
      answer?: string
    }

export interface WireQueueItem {
  entry: string
  text: string
}

export type AdapterResponse =
  | { v: 1; op: 'ready' }
  | { v: 1; op: 'side'; id: number; chat: WireSideChat }
  | { v: 1; op: 'sideack'; id: number; token: number; ok: boolean }
  | { v: 1; op: 'context'; id: number; failed: boolean }
  | ({ v: 1; op: 'records'; id: number; token: number } & WireRecords)
  | { v: 1; op: 'workingdiff'; id: number; token: number; result: WireWorkingDiff }
  | {
      v: 1
      op: 'requests'
      id: number
      token: number
      page: WireRequestsPage
      error?: SafeErrorCode
    }
  | { v: 1; op: 'queued'; id: number; token: number }
  | { v: 1; op: 'removed'; id: number; entry: string }
  | { v: 1; op: 'error'; id?: number; error: SafeErrorCode; token?: number; entry?: string }
  | {
      v: 1
      op: 'thread'
      id: number
      from: number
      messages: WireMessage[]
      info: DisplayInfo | null
      running: boolean
      more: boolean
      queue: WireQueueItem[]
      paused: boolean
    }

export type ParseOutcome =
  | { ok: true; request: AdapterRequest }
  | {
      ok: false
      op?: 'context' | 'records' | 'workingdiff' | SideRequest['op']
      id?: number
      error: SafeErrorCode
      token?: number
      entry?: string
    }

const MAX_SESSION_INDEX = 10_000
const MAX_PROMPT_CHARS = 256 * 1024
const MAX_ENTRY_ID_CHARS = 256
const MAX_U32 = 0xffff_ffff

const ALLOWED_REQUEST_KEYS = new Set(['v', 'op', 'id', 'text', 'entry', 'allow', 'now', 'token'])
const CHOOSE_REQUEST_KEYS = new Set(['v', 'op', 'id', 'entry', 'request', 'option'])

export function parseSessionIndex(value: unknown): number | undefined {
  if (
    typeof value === 'number' &&
    Number.isSafeInteger(value) &&
    value >= 0 &&
    value <= MAX_SESSION_INDEX
  ) {
    return value
  }
  return undefined
}

export function parseU32(value: unknown): number | undefined {
  if (typeof value === 'number' && Number.isInteger(value) && value >= 0 && value <= MAX_U32) {
    return value
  }
  return undefined
}

export function parseEntryId(value: unknown): string | undefined {
  if (
    typeof value === 'string' &&
    value.length <= MAX_ENTRY_ID_CHARS &&
    value.trim().length > 0 &&
    !/\p{Cc}/u.test(value)
  ) {
    return value
  }
  return undefined
}

function isAbsent(value: unknown): boolean {
  return value === undefined || value === null
}

/**
 * Validates one untrusted JSON line from stdin. Rejects unknown fields (such as untrusted paths or
 * agent overrides), unsupported operations, and malformed values without echoing user content.
 */
export function parseAdapterRequest(line: string): ParseOutcome {
  let raw: unknown
  try {
    raw = JSON.parse(line)
  } catch {
    return { ok: false, error: 'invalid_json' }
  }
  return parseAdapterObject(raw)
}

export function parseAdapterObject(raw: unknown): ParseOutcome {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    return { ok: false, error: 'invalid_request' }
  }
  const record = raw as Record<string, unknown>
  const id = parseSessionIndex(record.id)
  const op = record.op
  const queueToken = op === 'queue' ? parseU32(record.token) : undefined
  const readToken =
    op === 'records' || op === 'workingdiff' || isSideOp(op) ? parseU32(record.token) : undefined
  const unqueueEntry = op === 'unqueue' ? parseEntryId(record.entry) : undefined

  const fail = (error: SafeErrorCode): ParseOutcome => ({
    ok: false,
    ...(id !== undefined ? { id } : {}),
    ...(op === 'context' || op === 'records' || op === 'workingdiff' || isSideOp(op) ? { op } : {}),
    ...(readToken !== undefined ? { token: readToken } : {}),
    ...(queueToken !== undefined ? { token: queueToken } : {}),
    ...(unqueueEntry !== undefined ? { entry: unqueueEntry } : {}),
    error,
  })

  if (record.v !== 1) return fail('unsupported_version')
  if (id === undefined) return fail('invalid_session_id')

  if (isSideOp(op)) {
    if (readToken === undefined) return fail('invalid_token')
    const token = readToken
    const allowed = ['v', 'op', 'id', 'token']
    if (op === 'sideask') allowed.push('question', 'quote')
    if (op === 'sideclear') allowed.push('undo')
    if (op === 'sideunqueue') allowed.push('entry')
    if (Object.keys(record).some((key) => !allowed.includes(key))) return fail('unexpected_field')
    switch (op) {
      case 'sideask': {
        const { question, quote } = record
        if (typeof question !== 'string' || (quote !== undefined && typeof quote !== 'string')) {
          return fail('missing_text')
        }
        if (question.length > SIDE_TEXT || (quote?.length ?? 0) > SIDE_TEXT)
          return fail('text_too_long')
        if (!question.trim()) return fail('empty_text')
        // Reject isolated surrogates without rejecting non-BMP characters.
        if (/[\ud800-\udfff]/u.test(question) || /[\ud800-\udfff]/u.test(quote ?? '')) {
          return fail('invalid_request')
        }
        return {
          ok: true,
          request: { v: 1, op, id, token, question, ...(quote === undefined ? {} : { quote }) },
        }
      }
      case 'sideclear':
        if (typeof record.undo !== 'boolean') return fail('invalid_request')
        return { ok: true, request: { v: 1, op, id, token, undo: record.undo } }
      case 'sideunqueue':
        if (!sideIdentifier(record.entry)) return fail('invalid_entry')
        return { ok: true, request: { v: 1, op, id, token, entry: record.entry } }
      case 'sidestop':
        return { ok: true, request: { v: 1, op, id, token } }
    }
  }

  if (op === 'workingdiff') {
    if (Object.keys(record).some((key) => !['v', 'op', 'id', 'token', 'path'].includes(key))) {
      return fail('unexpected_field')
    }
    if (readToken === undefined) return fail('invalid_token')
    if (!workingPath(record.path)) return fail('invalid_path')
    return { ok: true, request: { v: 1, op, id, token: readToken, path: record.path } }
  }

  if (op === 'records') {
    if (Object.keys(record).some((key) => !['v', 'op', 'id', 'token', 'turn'].includes(key))) {
      return fail('unexpected_field')
    }
    if (readToken === undefined) return fail('invalid_token')
    const turn = record.turn
    if (
      typeof turn !== 'string' ||
      !/^turn-[1-9]\d{0,15}$/.test(turn) ||
      !Number.isSafeInteger(Number(turn.slice(5)))
    ) {
      return fail('invalid_turn')
    }
    return { ok: true, request: { v: 1, op, id, token: readToken, turn } }
  }

  if (op === 'context') {
    // No file names, paths, prompts, tokens or overrides, even when supplied as null.
    if (Object.keys(record).some((key) => !['v', 'op', 'id'].includes(key))) {
      return fail('unexpected_field')
    }
    return { ok: true, request: { v: 1, op, id } }
  }

  if (
    op !== 'prompt' &&
    op !== 'cancel' &&
    op !== 'permission' &&
    op !== 'choose' &&
    op !== 'page' &&
    op !== 'watch' &&
    op !== 'requests' &&
    op !== 'queue' &&
    op !== 'unqueue' &&
    op !== 'sendnow' &&
    op !== 'resume'
  ) {
    return fail('unsupported_op')
  }

  const allowed = op === 'choose' ? CHOOSE_REQUEST_KEYS : ALLOWED_REQUEST_KEYS
  for (const key of Object.keys(record)) {
    if (!allowed.has(key)) {
      return fail('unexpected_field')
    }
  }

  switch (op) {
    case 'prompt': {
      if (
        !isAbsent(record.entry) ||
        !isAbsent(record.allow) ||
        !isAbsent(record.now) ||
        !isAbsent(record.token)
      ) {
        return fail('unexpected_field')
      }
      if (typeof record.text !== 'string') return fail('missing_text')
      if (record.text.trim().length === 0) return fail('empty_text')
      if (record.text.length > MAX_PROMPT_CHARS) return fail('text_too_long')
      return { ok: true, request: { v: 1, op: 'prompt', id, text: record.text } }
    }
    case 'cancel': {
      if (
        !isAbsent(record.text) ||
        !isAbsent(record.entry) ||
        !isAbsent(record.allow) ||
        !isAbsent(record.now) ||
        !isAbsent(record.token)
      ) {
        return fail('unexpected_field')
      }
      return { ok: true, request: { v: 1, op: 'cancel', id } }
    }
    case 'choose': {
      const entry = parseEntryId(record.entry)
      if (entry === undefined) return fail('invalid_entry')
      const request = parseEntryId(record.request)
      if (request === undefined) return fail('invalid_permission_request')
      const option = parseEntryId(record.option)
      if (option === undefined) return fail('invalid_permission_option')
      return { ok: true, request: { v: 1, op, id, entry, request, option } }
    }
    case 'permission': {
      if (!isAbsent(record.text) || !isAbsent(record.now) || !isAbsent(record.token)) {
        return fail('unexpected_field')
      }
      const entry = parseEntryId(record.entry)
      if (entry === undefined) return fail('invalid_entry')
      if (typeof record.allow !== 'boolean') return fail('invalid_allow')
      return {
        ok: true,
        request: { v: 1, op: 'permission', id, entry, allow: record.allow },
      }
    }
    case 'page': {
      if (
        !isAbsent(record.text) ||
        !isAbsent(record.entry) ||
        !isAbsent(record.allow) ||
        !isAbsent(record.now) ||
        !isAbsent(record.token)
      ) {
        return fail('unexpected_field')
      }
      return { ok: true, request: { v: 1, op: 'page', id } }
    }
    case 'requests': {
      if (Object.keys(record).some((key) => !['v', 'op', 'id', 'token'].includes(key))) {
        return fail('unexpected_field')
      }
      const token = parseU32(record.token)
      if (token === undefined) return fail('invalid_token')
      return { ok: true, request: { v: 1, op, id, token } }
    }
    case 'watch': {
      if (
        !isAbsent(record.text) ||
        !isAbsent(record.entry) ||
        !isAbsent(record.allow) ||
        !isAbsent(record.now) ||
        !isAbsent(record.token)
      ) {
        return fail('unexpected_field')
      }
      return { ok: true, request: { v: 1, op: 'watch', id } }
    }
    case 'queue': {
      if (!isAbsent(record.entry) || !isAbsent(record.allow)) return fail('unexpected_field')
      if (queueToken === undefined) return fail('invalid_token')
      if (typeof record.now !== 'boolean') return fail('invalid_now')
      if (typeof record.text !== 'string') return fail('missing_text')
      if (record.text.trim().length === 0) return fail('empty_text')
      if (record.text.length > MAX_PROMPT_CHARS) return fail('text_too_long')
      return {
        ok: true,
        request: {
          v: 1,
          op: 'queue',
          id,
          text: record.text,
          now: record.now,
          token: queueToken,
        },
      }
    }
    case 'unqueue': {
      if (
        !isAbsent(record.text) ||
        !isAbsent(record.allow) ||
        !isAbsent(record.now) ||
        !isAbsent(record.token)
      ) {
        return fail('unexpected_field')
      }
      if (unqueueEntry === undefined) return fail('invalid_entry')
      return { ok: true, request: { v: 1, op: 'unqueue', id, entry: unqueueEntry } }
    }
    case 'sendnow': {
      if (
        !isAbsent(record.text) ||
        !isAbsent(record.allow) ||
        !isAbsent(record.now) ||
        !isAbsent(record.token)
      ) {
        return fail('unexpected_field')
      }
      const entry = parseEntryId(record.entry)
      if (entry === undefined) return fail('invalid_entry')
      return { ok: true, request: { v: 1, op: 'sendnow', id, entry } }
    }
    case 'resume': {
      if (
        !isAbsent(record.text) ||
        !isAbsent(record.entry) ||
        !isAbsent(record.allow) ||
        !isAbsent(record.now) ||
        !isAbsent(record.token)
      ) {
        return fail('unexpected_field')
      }
      return { ok: true, request: { v: 1, op: 'resume', id } }
    }
  }
}

/** Encodes a protocol response as a single UTF-8 JSON line safe for line-based parsers. */
export function encodeAdapterResponse(response: AdapterResponse): string {
  return (
    JSON.stringify(response).replaceAll('\u2028', '\\u2028').replaceAll('\u2029', '\\u2029') + '\n'
  )
}

export function isRunningStatus(status: SessionStatus): boolean {
  return status === 'running' || status === 'awaiting_permission'
}

export function isLargeHistoryPrompt(text: string): boolean {
  const trimmed = text.trim()
  return (
    trimmed === '/large-history' ||
    trimmed.startsWith('/large-history ') ||
    trimmed === '/scenario large-history' ||
    trimmed.startsWith('/scenario large-history ')
  )
}

function userText(content: readonly UserContent[]): string {
  const parts: string[] = []
  for (const item of content) {
    if (item.type === 'text') {
      if (item.text) parts.push(item.text)
    } else if (item.ref.kind === 'link') {
      parts.push(item.ref.name)
    } else if (item.ref.kind === 'attachment') {
      parts.push(item.ref.attachment.name)
    }
  }
  return parts.join('\n')
}

function stripOuterFence(markdown: string): string {
  const trimmed = markdown.trim()
  const match = /^```[^\r\n]*\r?\n([\s\S]*?)\r?\n?```$/.exec(trimmed)
  return match ? match[1]!.replace(/\r\n/g, '\n').trimEnd() : trimmed.replace(/\r\n/g, '\n')
}

function relativeDisplayPath(targetPath: string, projectPath: string | null): string {
  if (!projectPath) return targetPath.replaceAll('\\', '/')
  const rel = path.relative(projectPath, targetPath)
  if (!rel || rel.startsWith('..') || path.isAbsolute(rel)) {
    return targetPath.replaceAll('\\', '/')
  }
  return rel.replaceAll('\\', '/')
}

function formatDiffHunk(oldText: string | null, newText: string): string {
  const lines: string[] = []
  if (oldText) {
    for (const line of oldText.replace(/\r\n/g, '\n').replace(/\n$/, '').split('\n')) {
      lines.push(`- ${line}`)
    }
  }
  if (newText) {
    for (const line of newText.replace(/\r\n/g, '\n').replace(/\n$/, '').split('\n')) {
      lines.push(`+ ${line}`)
    }
  }
  return lines.join('\n')
}

function formatDiffHunks(hunks: readonly DiffHunk[]): string {
  return hunks
    .map(
      (hunk) =>
        `@@ -${hunk.oldStart} +${hunk.newStart} @@\n${formatDiffHunk(hunk.oldText, hunk.newText)}`,
    )
    .join('\n')
}

function formatToolContentItem(item: AnyToolContent, projectPath: string | null): string {
  if (isToolContentDigest(item)) {
    if (item.of === 'diff') {
      const file = relativeDisplayPath(item.path, projectPath)
      return `${file} (${item.size} bytes)`
    }
    return `(${item.lines} lines)`
  }
  if (item.type === 'markdown') {
    return stripOuterFence(item.markdown)
  }
  if (item.type === 'diff') {
    const header = relativeDisplayPath(item.path, projectPath)
    const body =
      item.hunks && item.hunks.length > 0
        ? formatDiffHunks(item.hunks)
        : formatDiffHunk(item.oldText, item.newText)
    return body ? `${header}\n${body}` : header
  }
  if (item.ref.kind === 'link') return item.ref.name
  if (item.ref.kind === 'attachment') return item.ref.attachment.name
  return ''
}

function formatLocations(entry: ToolEntry, projectPath: string | null): string {
  if (entry.locations.length === 0) return ''
  return entry.locations
    .map((loc) => {
      const rel = relativeDisplayPath(loc.path, projectPath)
      return loc.line !== undefined ? `${rel}:${loc.line}` : rel
    })
    .join(', ')
}

function formatToolOutput(entry: ToolEntry, projectPath: string | null): string {
  const parts = toolContentItems(entry)
    .map((item) => formatToolContentItem(item, projectPath))
    .filter((part) => part.length > 0)
  return parts.join('\n\n')
}

// Derive both counts and visible lines from the same bounded edit script. Keep
// common lines separate from edits in compact hunks and whole-file replacements.
function toolInfo(entry: ToolEntry, projectPath: string | null): WireToolInfo {
  const info: WireToolInfo = {
    kind: entry.toolKind,
    status: entry.status,
    path: entry.locations[0] ? relativeDisplayPath(entry.locations[0].path, projectPath) : null,
    changes: [],
  }
  if (entry.status !== 'completed' || entry.undone) return info
  for (const item of toolContentItems(entry)) {
    if (isToolContentDigest(item) || item.type !== 'diff') continue
    const file = relativeDisplayPath(item.path, projectPath)
    const patch = structuredDiffToPatch(
      hunksOfDiff(item)
        ? item
        : { ...item, oldText: item.oldText ?? '', oldStart: 1, newStart: 1, atEnd: true },
      { fileName: file },
    )
    if (!patch) continue
    let additions = 0
    let deletions = 0
    const lines = patch.slice(0, -1).split('\n').slice(3)
    for (const line of lines) {
      if (line.startsWith('+')) additions++
      if (line.startsWith('-')) deletions++
    }
    if (additions > 0 || deletions > 0 || item.oldText === null) {
      info.changes.push({
        path: file,
        created: item.oldText === null,
        additions,
        deletions,
        preview: patchPreview(lines),
      })
      info.path ??= file
    }
  }
  return info
}

function formatToolBody(entry: ToolEntry, projectPath: string | null): string {
  const output = formatToolOutput(entry, projectPath)
  if (output) return output
  if (entry.rawInput) return entry.rawInput
  if (entry.description) return entry.description
  const locations = formatLocations(entry, projectPath)
  if (locations) return locations
  if (entry.status === 'failed') return 'Failed'
  if (entry.status === 'cancelled') return 'Cancelled'
  if (entry.status === 'in_progress') return 'Running...'
  return ''
}

function formatPermissionDetail(entry: ToolEntry, projectPath: string | null): string {
  const segments: string[] = []
  if (entry.question) segments.push(entry.question)
  if (entry.permission?.reason) segments.push(entry.permission.reason)
  if (entry.description && entry.description !== entry.title) segments.push(entry.description)
  if (entry.rawInput && !segments.includes(entry.rawInput)) segments.push(entry.rawInput)
  const locations = formatLocations(entry, projectPath)
  if (locations && !segments.includes(locations)) segments.push(locations)
  const output = formatToolOutput(entry, projectPath)
  if (output && !segments.includes(output)) segments.push(output)
  return segments.join('\n\n') || entry.title
}

// ACP providers may extend permission kinds. Do not forward a kind this client cannot interpret.
const PERMISSION_KINDS = new Set<PermissionKind>([
  'allow_once',
  'allow_always',
  'reject_once',
  'reject_always',
])

export function supportedPermissionOption(option: PermissionOption): boolean {
  return (
    PERMISSION_KINDS.has(option.kind) &&
    parseEntryId(option.id) !== undefined &&
    typeof option.name === 'string' &&
    (option.description === undefined || typeof option.description === 'string') &&
    (option.preferred === undefined || typeof option.preferred === 'boolean') &&
    (option.note === undefined || typeof option.note === 'boolean')
  )
}

/** Structured asks and MCP forms require a different answer payload than one option id. */
export function acceptsPermissionChoice(entry: ToolEntry): boolean {
  return (
    entry.permission !== null &&
    parseEntryId(entry.id) !== undefined &&
    parseEntryId(entry.permission.requestId) !== undefined &&
    entry.permission.questions === undefined &&
    entry.permission.elicitation === undefined &&
    entry.elicitation === undefined
  )
}

function wireOption(option: PermissionOption): WirePermissionOption {
  // Pick only the presentation fields, even if a provider sends more metadata.
  const { id, name, kind, description, preferred, note } = option
  return {
    id,
    name,
    kind,
    ...(description !== undefined ? { description } : {}),
    ...(preferred !== undefined ? { preferred } : {}),
    ...(note !== undefined ? { note } : {}),
  }
}

function permissionMessage(entry: ToolEntry, projectPath: string | null): WireMessage {
  const base = {
    kind: 'permission' as const,
    entry: entry.id,
    title: entry.title,
    detail: formatPermissionDetail(entry, projectPath),
    ...(entry.question ? { question: entry.question } : {}),
  }
  const pending = entry.permission
  if (pending) {
    const risky = pending.risky ?? (entry.toolKind === 'execute' || entry.toolKind === 'delete')
    const options = pending.options.filter(supportedPermissionOption).map(wireOption)
    const unsupported = !acceptsPermissionChoice(entry) || !options.some((option) => !option.note)
    return {
      ...base,
      approved: null,
      request: pending.requestId,
      options,
      risk: pending.risk ?? (risky ? 'risky' : 'safe'),
      ...(unsupported ? { unsupported: true } : {}),
    }
  }
  const result = entry.permissionResult
  if (!result) throw new PreviewError('permission_not_pending')
  if (result === 'cancelled' || result === 'withdrawn') return { ...base, approved: false, result }
  return {
    ...base,
    approved: result.kind === 'allow_once' || result.kind === 'allow_always',
    result: result.kind,
    ...(result.name !== undefined ? { answer: result.name } : {}),
  }
}

function mapEntryUncached(entry: ThreadEntry, projectPath: string | null): WireMessage | null {
  switch (entry.kind) {
    case 'user': {
      if (entry.approval) return null
      const text = userText(entry.content)
      return text.length > 0 ? { kind: 'user', text } : null
    }
    case 'agent':
      return entry.markdown.length > 0 || entry.streaming
        ? { kind: 'assistant', text: entry.markdown }
        : null
    case 'tool': {
      if (entry.permission !== null || entry.permissionResult !== null) {
        return permissionMessage(entry, projectPath)
      }
      return {
        kind: 'tool',
        title: entry.title,
        body: formatToolBody(entry, projectPath),
        info: toolInfo(entry, projectPath),
      }
    }
    case 'thought':
      return entry.markdown.length > 0
        ? { kind: 'tool', title: 'Thinking', body: entry.markdown }
        : null
    case 'plan':
      return entry.items.length > 0
        ? {
            kind: 'tool',
            title: 'Plan',
            body: entry.items
              .map((item) => {
                const mark =
                  item.status === 'completed' ? 'x' : item.status === 'in_progress' ? '>' : ' '
                return `[${mark}] ${item.content}`
              })
              .join('\n'),
          }
        : null
    case 'notice': {
      if (entry.dismissed) return null
      const text = entry.description ? `${entry.title}\n\n${entry.description}` : entry.title
      return { kind: 'assistant', text }
    }
    case 'compaction':
      return {
        kind: 'tool',
        title: `Compaction (${entry.status})`,
        body: entry.summary,
      }
    default:
      return null
  }
}

/**
 * Memoizes `ThreadEntry -> WireMessage` by object identity (`applyPatches` preserves untouched
 * `ThreadEntry` references), keeping 1,000-entry streaming diffs O(changed entries).
 */
export class MessageMapper {
  private readonly cache = new WeakMap<ThreadEntry, WireMessage | null>()

  constructor(private readonly projectPath: string | null = null) {}

  mapThread(state: ThreadState): WireMessage[] {
    const messages: WireMessage[] = []
    for (const id of state.order) {
      const entry = state.byId[id]
      if (!entry) continue
      let mapped = this.cache.get(entry)
      if (mapped === undefined) {
        mapped = mapEntryUncached(entry, this.projectPath)
        this.cache.set(entry, mapped)
      }
      if (mapped !== null) messages.push(mapped)
    }
    return messages
  }
}

function sameOptions(a?: WirePermissionOption[], b?: WirePermissionOption[]): boolean {
  if (a === b) return true
  if (!a || !b || a.length !== b.length) return false
  return a.every((option, i) => {
    const other = b[i]!
    return (
      option.id === other.id &&
      option.name === other.name &&
      option.kind === other.kind &&
      option.description === other.description &&
      option.preferred === other.preferred &&
      option.note === other.note
    )
  })
}

export function sameWireMessage(a: WireMessage, b: WireMessage): boolean {
  if (a === b) return true
  if (a.kind !== b.kind) return false
  switch (a.kind) {
    case 'user':
    case 'assistant':
      return a.text === (b as typeof a).text
    case 'tool': {
      const other = b as typeof a
      return (
        a.title === other.title &&
        a.body === other.body &&
        (a.info === other.info || JSON.stringify(a.info) === JSON.stringify(other.info))
      )
    }
    case 'permission': {
      const other = b as typeof a
      return (
        a.entry === other.entry &&
        a.title === other.title &&
        a.detail === other.detail &&
        a.approved === other.approved &&
        a.request === other.request &&
        a.risk === other.risk &&
        a.question === other.question &&
        a.unsupported === other.unsupported &&
        a.result === other.result &&
        a.answer === other.answer &&
        sameOptions(a.options, other.options)
      )
    }
  }
}

export function mapSessionQueue(queue: readonly QueuedPrompt[]): WireQueueItem[] {
  const items: WireQueueItem[] = []
  for (const item of queue) {
    if (item.approval) continue
    const text = userText(item.content) || item.comments?.text || ''
    items.push({ entry: item.id, text })
  }
  return items
}

export function sameWireQueue(a: readonly WireQueueItem[], b: readonly WireQueueItem[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i]!.entry !== b[i]!.entry || a[i]!.text !== b[i]!.text) return false
  }
  return true
}

// Limit the UI replica to display values. Full choices, paths, environment,
// commands and connection settings stay in the host.
export interface DisplayInfo {
  status?: SessionStatus
  fullAccess?: boolean
  title: string | null
  createdAt: number
  updatedAt: number
  turnStartedAt: number | null
  suggestion: string | null
  model: string | null
  effort: string | null
  mode: string | null
  contextPercent: number | null
  contextUsed: number | null
  contextSize: number | null
  context: ReturnType<typeof displayContext>
  usage: ReturnType<typeof displayUsage>
  plan: DisplayPlan | null
}

export function displayInfo(session: SessionView, plan: DisplayPlan | null = null): DisplayInfo {
  function selected(category: 'model' | 'mode' | 'thought_level') {
    const item = session.config.find(
      (option) => option.category === category && option.type === 'select',
    )
    return item?.choices?.find((choice) => choice.value === item.value)?.name ?? null
  }
  const usage = shownUsage(session.usage, session.context?.breakdown ?? null)
  const measured =
    usage &&
    !usage.pending &&
    Number.isSafeInteger(usage.size) &&
    usage.size > 0 &&
    Number.isSafeInteger(usage.used) &&
    usage.used >= 0
  return {
    title: session.title,
    createdAt: session.createdAt,
    updatedAt: session.updatedAt,
    turnStartedAt: session.turnStartedAt ?? null,
    suggestion: session.suggestion?.trim() ? session.suggestion : null,
    model: selected('model'),
    effort: selected('thought_level'),
    mode: selected('mode'),
    contextPercent: measured ? Math.min(100, Math.round((100 * usage.used) / usage.size)) : null,
    contextUsed: measured ? usage.used : null,
    contextSize: measured ? usage.size : null,
    context: displayContext(session),
    usage: displayUsage(session),
    plan,
  }
}

function sameInfo(a: DisplayInfo, b: DisplayInfo): boolean {
  return (
    a.status === b.status &&
    a.fullAccess === b.fullAccess &&
    a.title === b.title &&
    a.createdAt === b.createdAt &&
    a.updatedAt === b.updatedAt &&
    a.turnStartedAt === b.turnStartedAt &&
    a.suggestion === b.suggestion &&
    a.model === b.model &&
    a.effort === b.effort &&
    a.mode === b.mode &&
    a.contextPercent === b.contextPercent &&
    a.contextUsed === b.contextUsed &&
    a.contextSize === b.contextSize &&
    isDeepStrictEqual(a.context, b.context) &&
    isDeepStrictEqual(a.usage, b.usage) &&
    isDeepStrictEqual(a.plan, b.plan)
  )
}

export interface SentThreadSnapshot {
  info: DisplayInfo
  messages: WireMessage[]
  running: boolean
  more: boolean
  queue: WireQueueItem[]
  paused: boolean
}

/**
 * Computes the minimal tail replacement `{ from, messages }` from `previous` to `next` so every
 * emitted frame satisfies `previous.slice(0, from).concat(messages) deepEquals next`. Also
 * returns an empty-tail delta (`from: next.messages.length, messages: []`) whenever only
 * display metadata, `running`, `more`, `queue`, or `paused` changed.
 */
export function diffThreadMessages(
  previous: SentThreadSnapshot | null,
  next: SentThreadSnapshot,
  forceFull = false,
): { from: number; messages: WireMessage[] } | null {
  if (forceFull || previous === null) {
    return { from: 0, messages: next.messages }
  }
  const limit = Math.min(previous.messages.length, next.messages.length)
  let common = 0
  while (common < limit && sameWireMessage(previous.messages[common]!, next.messages[common]!)) {
    common++
  }
  if (
    common === previous.messages.length &&
    common === next.messages.length &&
    sameInfo(previous.info, next.info) &&
    previous.running === next.running &&
    previous.more === next.more &&
    previous.paused === next.paused &&
    sameWireQueue(previous.queue, next.queue)
  ) {
    return null
  }
  return {
    from: common,
    messages: next.messages.slice(common),
  }
}
