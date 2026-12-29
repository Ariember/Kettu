import { Buffer } from 'node:buffer'
import type { LivePlanPanel, PlanPanelData } from './live-plan-panel'
import { createHash } from 'node:crypto'
import path from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import { harnessOf, isAgentId } from '@shared/agents'
import { hunksOfDiff, structuredDiffToPatch } from '@shared/diff-hunks'
import { redactLogText } from '@shared/log/process-log'
import {
  displayMcpCallsOf,
  isMcpToolDisplay,
  KETTU_SERVER,
  kettuGatewayCallOf,
  parseJsonToolInput,
} from '@shared/mcp-call'
import { MEMORY_ID } from '@shared/memory'
import { PortRequestError } from '@shared/port-rpc'
import type { OwnRelayProblem } from '@shared/remote/own-relay'
import { FORM_FIELDS, FORM_KEY_CHARS } from '../../../src/agent-host/elicitation'
import {
  assignSwarmMemberColors,
  DEFAULT_SWARM_CHANNEL,
  inferSwarmNaiveTimezoneOffsetMs,
  parseExplicitUtcTimestamp,
  parseNaiveSwarmTimestampAsUtc,
  swarmMemberColorOf,
  type SwarmMemberColorKey,
  type SwarmMemberInfo,
  type SwarmSnapshot,
} from '@shared/swarm'
import type {
  AnyToolContent,
  DiffHunk,
  FormField,
  PendingInterSessionTask,
  PendingPermission,
  PendingQuestion,
  PlanEntry,
  PermissionKind,
  PermissionOption,
  QuestionAnswer,
  QueuedPrompt,
  SessionStatus,
  SessionView,
  StopReason,
  ThreadEntry,
  ThreadState,
  ToolEntry,
  UserContent,
} from '@shared/thread'
import {
  entryTextLineage,
  isToolContentDigest,
  sessionReportFrom,
  toolContentItems,
} from '@shared/thread'
import { displaySpeed } from '@shared/output-speed'
import { isTurnUsage, type TurnUsage } from '@shared/turn-usage'
import type { WireRecords } from './records'
import type { WireRequestsPage } from './requests'
import { authorizationOrigin, validateMarketBrowserUrl } from './authorization-url'
import { projectInterruption, type WireInterruption } from './live-recovery'
import {
  parseWireImageSource,
  projectDrawing,
  projectToolImages,
  projectUserImages,
  type WireDrawing,
  type WireImageSource,
  type WireThreadImage,
  type WireThreadMediaResult,
} from './live-thread-media'
import { projectReviewEntry, type ComputerReviewScope, type WireReview } from './review-entries'
import {
  isSideOp,
  parseSideImageInputs,
  sideAskExceedsPromptBytes,
  sideIdentifier,
  SIDE_TEXT,
  MAX_SIDE_MODEL,
  MAX_SIDE_EFFORT,
  validSideOverrideText,
  validSideAskMode,
  type SideRequest,
  type WireSideChat,
} from './side'
import {
  displayCacheExpiry,
  displayContext,
  displayUsage,
  shownUsage,
  type DisplayPlan,
  type PreviewPlan,
} from './usage'
import { patchPreview, workingPath, type WireFileChange, type WireWorkingDiff } from './working'
export { displaySideChat } from './side'

export type RequestOp = AdapterRequest['op']

export type SafeErrorCode =
  | `relay_${OwnRelayProblem}`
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
  | 'invalid_permission_note'
  | 'invalid_permission_answers'
  | 'invalid_permission_form'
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
  | 'permission_browser_failed'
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
  | 'agent_trash_failed'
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

// Live replies include a fingerprint of the card the user actually saw.
// The isolated test adapter keeps its v1 shape.
export type PermissionChoice = { request: string; binding?: string } & (
  | { option: string; note?: string; answers?: never; fields?: never }
  | { answers: QuestionAnswer[]; option?: never; note?: never; fields?: never }
  | { option: string; fields: QuestionAnswer[]; note?: never; answers?: never }
)

export type AdapterRequest =
  | SideRequest
  | { v: 1; op: 'prompt'; id: number; text: string }
  | { v: 1; op: 'cancel'; id: number }
  | { v: 1; op: 'permission'; id: number; entry: string; allow: boolean }
  | ({ v: 1; op: 'choose'; id: number; entry: string } & PermissionChoice)
  | { v: 1; op: 'page'; id: number }
  | { v: 1; op: 'watch'; id: number }
  | { v: 1; op: 'requests'; id: number; token: number }
  | { v: 1; op: 'threadmedia'; id: number; token: number; source: WireImageSource }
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

type WireQuestion = PendingQuestion & {
  field?: {
    type:
      FormField['type'] | 'integer' | NonNullable<Extract<FormField, { type: 'text' }>['format']>
    required: boolean
    min?: string
    max?: string
  }
}

interface WireToolInfo {
  kind: ToolEntry['toolKind']
  status: ToolEntry['status']
  mcpDisplay?: { kettuTool?: string; memoryId?: string }
  path: string | null
  changes: WireFileChange[]
  review?: WireReview
  images?: WireThreadImage[]
  generatedImages?: true
  drawing?: WireDrawing
}

export interface WirePermissionAuthorization {
  server: string
  origin: string | null
  canOpen: boolean
}

export interface WireTurnModelUsage {
  model: string
  input: number
  output: number
  reasoning?: number
  cacheRead: number
  cacheWrite: number
  costUsd: number | null
}

export interface WireTurnUsage {
  models: WireTurnModelUsage[]
  costUsd: number | null
  partialCost?: true
  subscription?: boolean
}

export interface WireLimitNotice {
  kind: 'stopped' | 'other_models'
  window: string
  account: string
  agent: string
  agentId: string
  at: number
  resetsAt: number | null
  continuesAt: number | null
  next?: string
  nextId?: string
  coldCache?: true
  resetPassed?: true
  heldOutside?: true
  canSwitch: boolean
  backup?: { id: string; name: string }
}

export interface WireTurnEnd {
  stopReason: StopReason
  durationMs: number
  usage?: WireTurnUsage
}

export type WireMessage = { anchor?: string } & (
  | {
      kind: 'user'
      text: string
      at?: number
      deviceName?: string
      steered?: true
      noEdit?: true
      images?: WireThreadImage[]
      turnEnd?: WireTurnEnd
    }
  | { kind: 'assistant'; text: string; at?: number; turnEnd?: WireTurnEnd }
  | { kind: 'marker'; text: string; roundBreak?: true }
  | { kind: 'tool'; title: string; body: string; info?: WireToolInfo }
  | { kind: 'subagent'; sessionId: string }
  | {
      kind: 'permission'
      entry: string
      title: string
      detail: string
      approved: boolean | null
      request?: string
      options?: WirePermissionOption[]
      binding?: string
      quickActions?: true
      questions?: WireQuestion[]
      form?: string
      authorization?: WirePermissionAuthorization
      answered?: number
      submitted?: boolean
      risk?: PendingPermission['risk']
      question?: string
      unsupported?: boolean
      result?: PermissionKind | 'cancelled' | 'withdrawn'
      answer?: string
    }
)

export interface WireQueueItem {
  entry: string
  text: string
  editable?: true
}

export type ThreadAppendKind = 'assistant' | 'thinking'

export interface ThreadAppend {
  index: number
  kind: ThreadAppendKind
  anchor?: string
  baseBytes: number
  text: string
}

export interface ThreadDiff {
  from: number
  messages: WireMessage[]
  append?: ThreadAppend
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
  | {
      v: 1
      op: 'threadmedia'
      id: number
      token: number
      result: WireThreadMediaResult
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
      append?: ThreadAppend
      info: DisplayInfo | null
      running: boolean
      more: boolean
      queue: WireQueueItem[]
      paused: boolean
      pendingInterSession?: WirePendingInterSessionTask[]
    }

export type ParseOutcome =
  | { ok: true; request: AdapterRequest }
  | {
      ok: false
      op?: 'context' | 'records' | 'workingdiff' | 'threadmedia' | SideRequest['op']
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
const LIVE_CHOOSE_KEYS = new Set([...CHOOSE_REQUEST_KEYS, 'binding', 'note', 'answers', 'fields'])
const MAX_QUESTIONS = 20
const MAX_CHOICES = 100
const MAX_ANSWER_CHARS = 10_000
const MAX_NOTE_CHARS = 4_000

function permissionText(value: unknown, limit: number): value is string {
  return (
    typeof value === 'string' &&
    value.length <= limit &&
    value.trim().length > 0 &&
    !/[\0\ud800-\udfff]/u.test(value)
  )
}

function permissionId(value: unknown): string | undefined {
  const id = parseEntryId(value)
  return id && !/[\ud800-\udfff]/u.test(id) ? id : undefined
}

function parseAnswers(value: unknown, limit: number): QuestionAnswer[] | undefined {
  if (!Array.isArray(value) || value.length > limit) return
  const answers: QuestionAnswer[] = []
  const seen = new Set<number>()
  for (const item of value as unknown[]) {
    if (!item || typeof item !== 'object' || Array.isArray(item)) return
    if (Object.keys(item).some((k) => !['question', 'choices', 'text'].includes(k))) return
    const record = item as Record<string, unknown>
    const question = parseU32(record.question)
    const { choices, text } = record
    if (
      question === undefined ||
      question >= limit ||
      seen.has(question) ||
      !Array.isArray(choices) ||
      choices.length > MAX_CHOICES ||
      choices.some((i: unknown) => parseU32(i) === undefined) ||
      new Set(choices).size !== choices.length ||
      (text !== undefined && !permissionText(text, MAX_ANSWER_CHARS)) ||
      (!choices.length && text === undefined)
    )
      return
    seen.add(question)
    answers.push({ question, choices, ...(text === undefined ? {} : { text }) })
  }
  return answers
}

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

export function parseAdapterObject(raw: unknown, live = false): ParseOutcome {
  if (typeof raw !== 'object' || raw === null || Array.isArray(raw)) {
    return { ok: false, error: 'invalid_request' }
  }
  const record = raw as Record<string, unknown>
  const id = parseSessionIndex(record.id)
  const op = record.op
  const queueToken = op === 'queue' ? parseU32(record.token) : undefined
  const readToken =
    op === 'records' || op === 'workingdiff' || op === 'threadmedia' || isSideOp(op)
      ? parseU32(record.token)
      : undefined
  const unqueueEntry = op === 'unqueue' ? parseEntryId(record.entry) : undefined

  const fail = (error: SafeErrorCode): ParseOutcome => ({
    ok: false,
    ...(id !== undefined ? { id } : {}),
    ...(op === 'context' ||
    op === 'records' ||
    op === 'workingdiff' ||
    op === 'threadmedia' ||
    isSideOp(op)
      ? { op }
      : {}),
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
    if (op === 'sideask') {
      allowed.push('question', 'quote', 'images', 'model', 'effort', 'mode', 'fast')
      if (live) allowed.push('agent')
    }
    if (op === 'sideclear') allowed.push('undo')
    if (op === 'sideunqueue') allowed.push('entry')
    if (Object.keys(record).some((key) => !allowed.includes(key))) return fail('unexpected_field')
    switch (op) {
      case 'sideask': {
        const { question, quote, images, agent, model, effort, fast, mode } = record
        if (
          (model !== undefined && !validSideOverrideText(model, MAX_SIDE_MODEL)) ||
          (effort !== undefined && !validSideOverrideText(effort, MAX_SIDE_EFFORT)) ||
          (mode !== undefined && !validSideAskMode(mode)) ||
          (fast !== undefined && typeof fast !== 'boolean')
        )
          return fail('invalid_request')
        if (typeof question !== 'string' || (quote !== undefined && typeof quote !== 'string')) {
          return fail('missing_text')
        }
        if (question.length > SIDE_TEXT || (quote?.length ?? 0) > SIDE_TEXT)
          return fail('text_too_long')
        const parsedImages = parseSideImageInputs(images)
        if (!parsedImages.ok) {
          return fail(parsedImages.tooLarge ? 'text_too_long' : 'invalid_request')
        }
        if (!question.trim() && parsedImages.images.length === 0) return fail('empty_text')
        if (sideAskExceedsPromptBytes(question, quote, parsedImages.dataBytes)) {
          return fail('text_too_long')
        }
        // Reject isolated surrogates without rejecting non-BMP characters.
        if (/[\ud800-\udfff]/u.test(question) || /[\ud800-\udfff]/u.test(quote ?? '')) {
          return fail('invalid_request')
        }
        let parsedAgent: string | undefined
        if (agent !== undefined) {
          if (
            !live ||
            typeof agent !== 'string' ||
            agent !== agent.trim() ||
            agent.length === 0 ||
            agent.length > MAX_ENTRY_ID_CHARS ||
            /[\p{Cc}\ud800-\udfff]/u.test(agent) ||
            !isAgentId(agent) ||
            harnessOf(agent) === 'fake-agent'
          ) {
            return fail('invalid_request')
          }
          parsedAgent = agent
        }
        return {
          ok: true,
          request: {
            v: 1,
            op,
            id,
            token,
            question,
            ...(quote === undefined ? {} : { quote }),
            ...(parsedImages.images.length > 0 ? { images: parsedImages.images } : {}),
            ...(parsedAgent === undefined ? {} : { agent: parsedAgent }),
            ...(model !== undefined && { model }),
            ...(effort !== undefined && { effort }),
            ...(fast !== undefined && { fast }),
            ...(mode !== undefined && { mode }),
          },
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

  if (op === 'threadmedia') {
    if (Object.keys(record).some((key) => !['v', 'op', 'id', 'token', 'source'].includes(key))) {
      return fail('unexpected_field')
    }
    if (readToken === undefined || readToken === 0) return fail('invalid_token')
    const source = parseWireImageSource(record.source)
    if (!source) return fail('invalid_request')
    return { ok: true, request: { v: 1, op, id, token: readToken, source } }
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

  const allowed =
    op === 'choose' ? (live ? LIVE_CHOOSE_KEYS : CHOOSE_REQUEST_KEYS) : ALLOWED_REQUEST_KEYS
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
      const entry = permissionId(record.entry)
      if (entry === undefined) return fail('invalid_entry')
      const request = permissionId(record.request)
      if (request === undefined) return fail('invalid_permission_request')
      const { binding, note } = record
      if (binding !== undefined && (typeof binding !== 'string' || !/^[a-f0-9]{64}$/.test(binding)))
        return fail('invalid_permission_request')
      const base = {
        v: 1 as const,
        op: 'choose' as const,
        id,
        entry,
        request,
        ...(binding === undefined ? {} : { binding }),
      }
      if (record.answers !== undefined) {
        if (record.option !== undefined || note !== undefined || record.fields !== undefined)
          return fail('unexpected_field')
        const answers = parseAnswers(record.answers, MAX_QUESTIONS)
        if (!answers) return fail('invalid_permission_answers')
        return { ok: true, request: { ...base, answers } }
      }
      const option = permissionId(record.option)
      if (option === undefined) return fail('invalid_permission_option')
      if (record.fields !== undefined) {
        if (note !== undefined) return fail('unexpected_field')
        const fields = parseAnswers(record.fields, FORM_FIELDS)
        if (!fields) return fail('invalid_permission_form')
        return { ok: true, request: { ...base, option, fields } }
      }
      if (note !== undefined && !permissionText(note, MAX_NOTE_CHARS))
        return fail('invalid_permission_note')
      return {
        ok: true,
        request: { ...base, option, ...(note === undefined ? {} : { note: note.trim() }) },
      }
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

function messageDeviceName(value: unknown): string | undefined {
  if (typeof value !== 'string' || value.length > 256) return undefined
  const name = value.replace(/[\s\p{Cc}\p{Cs}\u202a-\u202e\u2066-\u2069]+/gu, ' ').trim()
  return name && redactLogText(name) === name ? name : undefined
}

function userText(content: readonly UserContent[], includeImageAttachmentNames = false): string {
  const parts: string[] = []
  for (const item of content) {
    if (item.type === 'text') {
      if (item.text) parts.push(item.text)
    } else if (item.ref.kind === 'link') {
      parts.push(item.ref.name)
    } else if (item.ref.kind === 'plugin') {
      const mention = '@' + item.ref.word
      if (!content.some((part) => part.type === 'text' && part.text.includes(mention)))
        parts.push(mention)
    } else if (item.ref.kind === 'attachment') {
      if (includeImageAttachmentNames || item.ref.attachment.type !== 'image') {
        parts.push(item.ref.attachment.name)
      }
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

// Keep the original kind for plugin matching. Only pass the display name and
// a memory slug, never an MCP argument object, to the native tool row.
function mcpDisplay(entry: ToolEntry): WireToolInfo['mcpDisplay'] {
  const resolved = displayMcpCallsOf(entry.title, entry.rawInput)
  if (!resolved) return entry.toolKind === 'execute' && isMcpToolDisplay(entry) ? {} : undefined
  const [call] = resolved.calls
  if (!resolved.allowKettuLookup || resolved.calls.length !== 1 || call?.server !== KETTU_SERVER) {
    return entry.toolKind === 'execute' ? {} : undefined
  }
  const gateway = kettuGatewayCallOf(entry.title, entry.rawInput)
  const kettuTool = gateway?.tool ?? call.tool
  if (!/^[a-z0-9_]{1,80}$/.test(kettuTool)) return {}
  if (kettuTool !== 'read_memory' || !call.direct) return { kettuTool }
  const args = gateway?.arguments ?? resolved.unwrappedArgs ?? parseJsonToolInput(entry.rawInput)
  const id = args?.id
  return typeof id === 'string' && MEMORY_ID.test(id) ? { kettuTool, memoryId: id } : { kettuTool }
}

// Derive both counts and visible lines from the same bounded edit script. Keep
// common lines separate from edits in compact hunks and whole-file replacements.
function toolInfo(entry: ToolEntry, projectPath: string | null): WireToolInfo {
  const { images, generatedImages } = projectToolImages(entry, projectPath)
  const display = mcpDisplay(entry)
  const drawing = !display && images.length === 0 ? projectDrawing(entry) : undefined
  const info: WireToolInfo = {
    kind: entry.toolKind,
    status: entry.status,
    ...(display ? { mcpDisplay: display } : {}),
    path: entry.locations[0] ? relativeDisplayPath(entry.locations[0].path, projectPath) : null,
    changes: [],
    ...(images.length > 0 ? { images } : {}),
    ...(generatedImages ? { generatedImages: true as const } : {}),
    ...(drawing ? { drawing } : {}),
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
    !!option &&
    PERMISSION_KINDS.has(option.kind) &&
    permissionId(option.id) !== undefined &&
    typeof option.name === 'string' &&
    !!option.name.trim() &&
    (option.description === undefined || typeof option.description === 'string') &&
    (option.preferred === undefined || typeof option.preferred === 'boolean') &&
    (option.note === undefined || typeof option.note === 'boolean')
  )
}

/** Structured asks and MCP forms require a different answer payload than one option id. */
export function acceptsPermissionChoice(entry: ToolEntry): boolean {
  return (
    entry.permission !== null &&
    permissionId(entry.id) !== undefined &&
    permissionId(entry.permission.requestId) !== undefined &&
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

// Do not copy a provider's extra fields, form defaults or machine values to GPUI.
function wireQuestions(questions: PendingQuestion[]): WireQuestion[] | undefined {
  if (!Array.isArray(questions) || !questions.length || questions.length > MAX_QUESTIONS) return
  const result: WireQuestion[] = []
  for (const item of questions) {
    if (!item) return
    const { header, question, options, multiSelect, allowsText, secret } = item
    if (
      typeof header !== 'string' ||
      typeof question !== 'string' ||
      !(header.trim() || question.trim()) ||
      typeof multiSelect !== 'boolean' ||
      typeof allowsText !== 'boolean' ||
      typeof secret !== 'boolean' ||
      !Array.isArray(options) ||
      (!options.length && !allowsText) ||
      options.some(
        (o) =>
          !o ||
          typeof o.label !== 'string' ||
          !o.label.trim() ||
          (o.description !== undefined && typeof o.description !== 'string'),
      )
    )
      return
    result.push({
      header,
      question,
      multiSelect,
      allowsText,
      secret,
      options: options.map(({ label, description }) => ({
        label,
        ...(description === undefined ? {} : { description }),
      })),
    })
  }
  return result
}

function wireFields(fields: FormField[]): WireQuestion[] | undefined {
  if (!Array.isArray(fields) || fields.length > FORM_FIELDS) return
  const result: WireQuestion[] = []
  const keys = new Set<string>()
  for (const item of fields) {
    if (
      !item ||
      !permissionText(item.key, FORM_KEY_CHARS) ||
      keys.has(item.key) ||
      typeof item.title !== 'string' ||
      !item.title.trim() ||
      typeof item.required !== 'boolean' ||
      (item.description !== undefined && typeof item.description !== 'string')
    )
      return
    keys.add(item.key)
    const field: NonNullable<WireQuestion['field']> = { type: item.type, required: item.required }
    let options: PendingQuestion['options'] = []
    let min: number | undefined
    let max: number | undefined
    switch (item.type) {
      case 'text':
        if (item.format !== undefined) {
          if (!['email', 'uri', 'date', 'date-time'].includes(item.format)) return
          field.type = item.format
        }
        min = item.minLength
        max = item.maxLength
        break
      case 'number':
        if (typeof item.integer !== 'boolean') return
        if (item.integer) field.type = 'integer'
        min = item.minimum
        max = item.maximum
        break
      case 'boolean':
        options = [{ label: 'true' }, { label: 'false' }]
        break
      case 'choice':
      case 'choices':
        if (
          !Array.isArray(item.choices) ||
          !item.choices.length ||
          item.choices.some(
            (o) =>
              !o ||
              typeof o.value !== 'string' ||
              typeof o.label !== 'string' ||
              !o.label.trim() ||
              o.value.length > (item.type === 'choice' ? MAX_ANSWER_CHARS : 1_000),
          ) ||
          new Set(item.choices.map((o) => o.value)).size !== item.choices.length
        )
          return
        options = item.choices.map(({ label }) => ({ label }))
        if (item.type === 'choices') {
          min = item.minItems
          max = item.maxItems
        }
        break
      default:
        return
    }
    if (min !== undefined) field.min = String(min)
    if (max !== undefined) field.max = String(max)
    result.push({
      header: item.title,
      question: item.description ?? '',
      options,
      multiSelect: item.type === 'choices',
      allowsText: item.type === 'number' || item.type === 'text',
      secret: false,
      field,
    })
  }
  return result
}

type PermissionMessage = Extract<WireMessage, { kind: 'permission' }>

const MAX_AUTHORIZATION_SERVER_CHARS = 120
const SCOPED_PACKAGE_SERVER_RE = /^@[a-z0-9][a-z0-9._-]{0,63}\/[a-z0-9][a-z0-9._-]{0,63}$/i
const URL_SCHEME_IN_SERVER_RE = /(?:^|\s)[a-z][a-z0-9+.-]*:\S/i
const PERCENT_ENCODED_RE = /%[0-9a-f]{2}/i

function sanitizeAuthorizationServer(value: unknown): string | null {
  if (!permissionText(value, MAX_ANSWER_CHARS)) return null
  const clean = value
    .replace(/[\u202a-\u202e\u2066-\u2069]/g, '')
    .replace(/\p{Cc}+/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (!clean || Array.from(clean).length > MAX_AUTHORIZATION_SERVER_CHARS) return null
  if (
    clean.includes('?') ||
    clean.includes('#') ||
    clean.includes('\\') ||
    clean.includes('..') ||
    clean.includes('=') ||
    PERCENT_ENCODED_RE.test(clean)
  ) {
    return null
  }
  // Never echo URLs with paths/queries/fragments, protocol-relative URLs, or arbitrary paths.
  if (clean.includes('://')) {
    const origin = authorizationOrigin(clean)
    if (!origin) return null
    const afterScheme = clean.slice(clean.indexOf('://') + 3)
    if (afterScheme.includes('/')) return null
    return origin
  }
  if (clean.includes('/')) {
    return SCOPED_PACKAGE_SERVER_RE.test(clean) ? clean : null
  }
  if (clean.includes('@') || URL_SCHEME_IN_SERVER_RE.test(clean)) return null
  return clean
}

function authorizationWireOption(option: WirePermissionOption): WirePermissionOption {
  // Strip upstream option labels, descriptions, and preferred flags; GPUI localizes by kind.
  return {
    id: option.id,
    name: option.kind === 'allow_once' ? 'Allow once' : 'Decline',
    kind: option.kind,
  }
}

function permissionMessage(
  entry: ToolEntry,
  projectPath: string | null,
  liveSession?: string,
  canOpenAuthorization = false,
): PermissionMessage {
  const pending = entry.permission
  const result = entry.permissionResult
  const ask = pending?.questions
  const elicitation = pending?.elicitation
  const structured =
    ask !== undefined || elicitation !== undefined || entry.elicitation !== undefined
  const isUrlElicitation = elicitation?.kind === 'url' || entry.elicitation?.kind === 'url'
  const urlServer = isUrlElicitation
    ? sanitizeAuthorizationServer(
        elicitation?.kind === 'url'
          ? elicitation.server
          : entry.elicitation?.kind === 'url'
            ? entry.elicitation.server
            : undefined,
      )
    : null
  const plan = pending?.plan
  // Raw tool input can include the whole original schema or private answers.
  const answered = result && typeof result === 'object' && (result.questions || result.fields)
  const detail = isUrlElicitation
    ? ''
    : liveSession && (structured || answered || plan || entry.question !== undefined)
      ? [
          !structured && entry.question,
          pending?.reason,
          plan?.markdown,
          elicitation?.kind === 'form' && elicitation.message,
        ]
          .filter(Boolean)
          .join('\n\n')
      : formatPermissionDetail(entry, projectPath)
  const base = {
    kind: 'permission' as const,
    entry: entry.id,
    title: isUrlElicitation ? (urlServer ?? '') : entry.title,
    detail,
    ...(!isUrlElicitation && entry.question !== undefined ? { question: entry.question } : {}),
  }
  if (pending) {
    const risky = pending.risky ?? (entry.toolKind === 'execute' || entry.toolKind === 'delete')
    const options = Array.isArray(pending.options)
      ? pending.options.filter(supportedPermissionOption).map(wireOption)
      : []
    const card: PermissionMessage = {
      ...base,
      approved: null,
      request: pending.requestId,
      options,
      risk: pending.risk ?? (risky ? 'risky' : 'safe'),
    }
    if (!liveSession) {
      if (!acceptsPermissionChoice(entry) || !options.some((o) => !o.note)) card.unsupported = true
      if (isUrlElicitation) card.options = []
      return card
    }
    if (
      !permissionId(entry.id) ||
      !permissionId(pending.requestId) ||
      result !== null ||
      !Array.isArray(pending.options) ||
      (plan && structured)
    )
      return { ...card, unsupported: true, options: [] }
    if (ask !== undefined) {
      // The fallback options answer only the first question on older clients.
      card.options = []
      const questions = wireQuestions(ask)
      if (!questions || elicitation !== undefined || entry.elicitation !== undefined)
        return { ...card, unsupported: true }
      card.questions = questions
    } else {
      if (
        !options.length ||
        options.length !== pending.options.length ||
        new Set(options.map((o) => o.id)).size !== options.length
      )
        return { ...card, unsupported: true, options: [] }
      if (structured) {
        if (elicitation?.kind === 'form') {
          const questions = wireFields(elicitation.fields)
          if (
            !questions ||
            ('url' in elicitation && (elicitation as { url?: unknown }).url !== undefined) ||
            !permissionText(elicitation.server, MAX_ANSWER_CHARS) ||
            typeof elicitation.message !== 'string' ||
            (entry.elicitation !== undefined &&
              (entry.elicitation.kind !== 'form' ||
                entry.elicitation.server !== elicitation.server ||
                entry.elicitation.url !== undefined)) ||
            options.filter((o) => o.kind === 'allow_once').length !== 1 ||
            options.filter((o) => o.kind === 'reject_once').length > 1 ||
            options.some((o) => o.note || !['allow_once', 'reject_once'].includes(o.kind))
          )
            return { ...card, unsupported: true, options: [] }
          card.form = elicitation.server
          card.questions = questions
        } else if (elicitation?.kind === 'url') {
          const allowOptions = options.filter((o) => o.kind === 'allow_once')
          const rejectOptions = options.filter((o) => o.kind === 'reject_once')
          if (
            ('fields' in elicitation &&
              (elicitation as { fields?: unknown }).fields !== undefined) ||
            entry.question !== undefined ||
            !urlServer ||
            typeof elicitation.message !== 'string' ||
            typeof elicitation.url !== 'string' ||
            (entry.elicitation !== undefined &&
              (entry.elicitation.kind !== 'url' ||
                entry.elicitation.server !== elicitation.server ||
                (entry.elicitation.url !== undefined &&
                  entry.elicitation.url !== elicitation.url))) ||
            allowOptions.length > 1 ||
            rejectOptions.length > 1 ||
            options.some((o) => o.note || !['allow_once', 'reject_once'].includes(o.kind))
          )
            return { ...card, unsupported: true, options: [] }
          const safeUrl = validateMarketBrowserUrl(elicitation.url)
          const origin = safeUrl ? authorizationOrigin(safeUrl) : null
          const canOpen = Boolean(
            canOpenAuthorization && safeUrl && origin && allowOptions.length === 1,
          )
          const visibleOptions = canOpen ? options : rejectOptions
          if (!visibleOptions.length) return { ...card, unsupported: true, options: [] }
          card.options = visibleOptions.map(authorizationWireOption)
          card.authorization = { server: urlServer, origin, canOpen }
        } else {
          return { ...card, unsupported: true, options: [] }
        }
      }
    }
    if (!structured && !plan && entry.question === undefined && !options.some((o) => o.note))
      card.quickActions = true
    // An updated command can reuse a request id before the window has repainted.
    // Include hidden field mappings and raw authorization URLs in the hash, never on the wire.
    const mapping =
      elicitation?.kind === 'form'
        ? elicitation.fields.map((f) => [
            f.key,
            f.type === 'choice' || f.type === 'choices' ? f.choices.map((o) => o.value) : null,
          ])
        : elicitation?.kind === 'url'
          ? ['url', elicitation.url]
          : null
    card.binding = createHash('sha256')
      .update(JSON.stringify([liveSession, card, mapping]))
      .digest('hex')
    return card
  }
  if (!result) throw new PreviewError('permission_not_pending')
  const settledAuthorization: WirePermissionAuthorization | undefined =
    liveSession && entry.elicitation?.kind === 'url' && urlServer
      ? {
          server: urlServer,
          origin: authorizationOrigin(entry.elicitation.url),
          canOpen: false,
        }
      : undefined
  if (result === 'cancelled' || result === 'withdrawn') {
    return {
      ...base,
      approved: false,
      result,
      ...(settledAuthorization ? { authorization: settledAuthorization } : {}),
    }
  }
  return {
    ...base,
    approved: result.kind === 'allow_once' || result.kind === 'allow_always',
    result: result.kind,
    ...(settledAuthorization ? { authorization: settledAuthorization } : {}),
    ...(liveSession && result.questions
      ? { answered: result.questions.filter((q) => q.answered).length }
      : liveSession && result.fields
        ? { submitted: true }
        : !isUrlElicitation && result.name !== undefined
          ? { answer: result.name }
          : {}),
  }
}

export type ReviewCapabilities = Omit<ComputerReviewScope, 'generation' | 'sessionId'>

function planBody(entry: PlanEntry): string {
  return entry.items
    .map((item) => {
      const mark = item.status === 'completed' ? 'x' : item.status === 'in_progress' ? '>' : ' '
      return `[${mark}] ${item.content.replace(/[\r\n]+/g, ' ')}`
    })
    .join('\n')
}

function mapEntryUncached(
  entry: ThreadEntry,
  projectPath: string | null,
  liveSession?: string,
  canOpenAuthorization = false,
  computerGeneration?: (sessionId: string) => number | undefined,
  reviewCapabilities?: ReviewCapabilities,
): WireMessage | null {
  switch (entry.kind) {
    case 'user': {
      if (entry.approval) return null
      const handoff = sessionReportFrom(entry)?.handoff ?? entry.from?.handoff
      if (handoff && liveSession) {
        const projected = projectReviewEntry(
          entry,
          reviewCapabilities || computerGeneration
            ? {
                ...reviewCapabilities,
                sessionId: liveSession,
                generation: computerGeneration?.(liveSession),
              }
            : undefined,
        )
        if (projected) {
          return {
            kind: 'tool',
            title: projected.title,
            body: projected.body,
            info: {
              kind: 'other',
              status: 'completed',
              path: null,
              changes: [],
              review: projected.review,
            },
          }
        }
      }
      const text = userText(entry.content)
      const images = projectUserImages(entry)
      if (text.length === 0 && images.length === 0) return null
      const at = entry.at
      const deviceName = messageDeviceName(entry.device?.name)
      // The rewind service rechecks the original entry before restoring a plain-text prompt.
      const noEdit =
        entry.from ||
        entry.kettu ||
        entry.device ||
        entry.channel ||
        entry.shown ||
        entry.attached?.length ||
        entry.content.some((item) => item.type !== 'text' || item.command !== undefined)
      return {
        kind: 'user',
        text,
        ...(typeof at === 'number' && Number.isSafeInteger(at) && at > 0 ? { at } : {}),
        ...(deviceName ? { deviceName } : {}),
        ...(entry.steered ? { steered: true as const } : {}),
        ...(noEdit ? { noEdit: true as const } : {}),
        ...(images.length > 0 ? { images } : {}),
      }
    }
    case 'agent': {
      if (entry.markdown.length === 0 && !entry.streaming) return null
      const at = typeof entry.at === 'number' && Number.isFinite(entry.at) ? entry.at : undefined
      return { kind: 'assistant', text: entry.markdown, ...(at !== undefined ? { at } : {}) }
    }
    case 'subagent':
    case 'session_started':
      return liveSession && parseEntryId(entry.sessionId) && entry.sessionId !== liveSession
        ? { kind: 'subagent', sessionId: entry.sessionId }
        : null
    case 'tool': {
      if (entry.permission !== null || entry.permissionResult !== null) {
        return permissionMessage(entry, projectPath, liveSession, canOpenAuthorization)
      }
      if (entry.elicitation?.kind === 'url') {
        return {
          kind: 'tool',
          title: sanitizeAuthorizationServer(entry.elicitation.server) ?? '',
          body: '',
          info: {
            kind: entry.toolKind,
            status: entry.status,
            path: null,
            changes: [],
          },
        }
      }
      const info = toolInfo(entry, projectPath)
      return {
        kind: 'tool',
        title: entry.title,
        body: info.drawing ? '' : formatToolBody(entry, projectPath),
        info,
      }
    }
    case 'thought':
      return entry.markdown.length > 0
        ? { kind: 'tool', title: 'Thinking', body: entry.markdown }
        : null
    case 'plan':
      return null
    case 'notice': {
      if (entry.dismissed) return null
      if (entry.restarted || entry.backgroundEnded || entry.runsOn) {
        const text = [entry.title, entry.description].filter(Boolean).join(' \u00b7 ')
        return {
          kind: 'marker',
          text,
          ...(entry.backgroundEnded ? { roundBreak: true as const } : {}),
        }
      }
      const text = entry.description ? `${entry.title}\n\n${entry.description}` : entry.title
      return { kind: 'assistant', text }
    }
    case 'compaction':
      return {
        kind: 'tool',
        title: `Compaction (${entry.status})`,
        body: entry.summary,
      }
    default: {
      if (!liveSession) return null
      const projected = projectReviewEntry(
        entry,
        reviewCapabilities || (entry.kind === 'computer_app' && computerGeneration)
          ? {
              ...reviewCapabilities,
              sessionId: liveSession,
              generation: computerGeneration?.(liveSession),
            }
          : undefined,
      )
      if (!projected) return null
      return {
        kind: 'tool',
        title: projected.title,
        body: projected.body,
        info: {
          kind: 'other',
          status: 'completed',
          path: null,
          changes: [],
          review: projected.review,
        },
      }
    }
  }
}

// Positions shift when pages are prepended and some entries are omitted from
// the view. Use the same opaque identifier in both search and thread updates.
export function messageAnchor(sessionId: string, entryId: string): string {
  return createHash('sha256')
    .update(JSON.stringify([sessionId, entryId]))
    .digest('hex')
}

const wireLineage = new WeakMap<WireMessage, symbol>()
const wireUtf8Bytes = new WeakMap<WireMessage, { len: number; bytes: number }>()

function hasLoneSurrogate(text: string): boolean {
  return /[\ud800-\udfff]/u.test(text)
}

function appendableText(message: WireMessage): { kind: ThreadAppendKind; text: string } | null {
  if (message.kind === 'assistant') {
    return { kind: 'assistant', text: message.text }
  }
  if (message.kind === 'tool' && message.title === 'Thinking' && message.info === undefined) {
    return { kind: 'thinking', text: message.body }
  }
  return null
}

function tryTailAppend(
  prev: WireMessage,
  next: WireMessage,
  index: number,
  appended = '',
): ThreadAppend | null {
  if (!prev.anchor || prev.anchor !== next.anchor) return null
  if (
    prev.kind === 'assistant' &&
    next.kind === 'assistant' &&
    (prev.at !== next.at || !sameTurnEnd(prev.turnEnd, next.turnEnd))
  ) {
    return null
  }
  const before = appendableText(prev)
  const after = appendableText(next)
  if (!before || !after || before.kind !== after.kind) return null
  if (after.text.length <= before.text.length) return null

  const prevLineage = wireLineage.get(prev)
  const sameLineage = prevLineage !== undefined && prevLineage === wireLineage.get(next)
  if (!sameLineage && !after.text.startsWith(before.text)) return null

  const cached = wireUtf8Bytes.get(prev)
  let baseBytes: number
  if (cached !== undefined && cached.len === before.text.length) {
    baseBytes = cached.bytes
  } else {
    if (hasLoneSurrogate(before.text)) return null
    baseBytes = Buffer.byteLength(before.text, 'utf8')
    wireUtf8Bytes.set(prev, { len: before.text.length, bytes: baseBytes })
  }

  // Slicing a concatenated string can flatten the entire reply on every frame.
  // A read between paints can have already applied part of the suffix.
  const delta =
    sameLineage && before.text.length + appended.length === after.text.length
      ? appended
      : after.text.slice(before.text.length)
  if (delta.length === 0 || hasLoneSurrogate(delta)) return null
  const deltaBytes = Buffer.byteLength(delta, 'utf8')
  wireUtf8Bytes.set(next, { len: after.text.length, bytes: baseBytes + deltaBytes })

  return {
    index,
    kind: after.kind,
    ...(next.anchor !== undefined ? { anchor: next.anchor } : {}),
    baseBytes,
    text: delta,
  }
}

/**
 * Memoizes entries by identity. A replica can also keep its last projection
 * across session metadata changes and appends to the final entry.
 */
export class MessageMapper {
  private readonly cache = new WeakMap<ThreadEntry, WireMessage | null>()
  private readonly permissionSessions = new WeakMap<ToolEntry, string>()
  private readonly tails = new WeakMap<
    ThreadState,
    { messages: WireMessage[]; entry: ThreadEntry | undefined; earlierPlan: PlanEntry | null }
  >()

  constructor(
    private readonly projectPath: string | null = null,
    private readonly live = false,
    private readonly canOpenAuthorization = false,
    private readonly computerGeneration?: (sessionId: string) => number | undefined,
    private readonly reviewCapabilities?: ReviewCapabilities,
    private readonly isChild?: (parentId: string, childId: string) => boolean,
  ) {}

  private anchored<T extends WireMessage | null>(message: T, session: string, id: string): T {
    if (message && this.live) message.anchor = messageAnchor(session, id)
    return message
  }

  permission(entry: ToolEntry, sessionId: string): PermissionMessage {
    const card = permissionMessage(
      entry,
      this.projectPath,
      this.live ? sessionId : undefined,
      this.live && this.canOpenAuthorization,
    )
    return this.anchored(card, sessionId, entry.id)
  }

  review(entry: ThreadEntry, sessionId: string): WireMessage | null {
    if (!this.live) return null
    switch (entry.kind) {
      case 'user':
        if (!sessionReportFrom(entry)?.handoff && !entry.from?.handoff) return null
        break
      case 'agent':
      case 'subagent':
      case 'session_started':
      case 'tool':
      case 'thought':
      case 'plan':
      case 'notice':
      case 'compaction':
        return null
    }
    const mapped = mapEntryUncached(
      entry,
      this.projectPath,
      sessionId,
      false,
      this.computerGeneration,
      this.reviewCapabilities,
    )
    return mapped ? this.anchored(mapped, sessionId, entry.id) : null
  }

  entry(entry: ThreadEntry, sessionId: string): WireMessage | null {
    if (!this.live) return null
    if (
      (entry.kind === 'subagent' || entry.kind === 'session_started') &&
      !this.isChild?.(sessionId, entry.sessionId)
    )
      return null
    const mapped = mapEntryUncached(
      entry,
      this.projectPath,
      sessionId,
      this.live && this.canOpenAuthorization,
      this.computerGeneration,
      this.reviewCapabilities,
    )
    return mapped ? this.anchored(mapped, sessionId, entry.id) : null
  }

  reuseThread(
    state: ThreadState,
    previous: SentThreadSnapshot,
    info: DisplayInfo,
    earlierPlan: PlanEntry | null,
    appended: string,
  ): ThreadDiff | 'unchanged' | null {
    const { messages } = previous
    const tail = this.tails.get(state)
    // An off-page plan can change without touching the loaded thread state.
    if (tail?.messages !== messages || tail.earlierPlan !== earlierPlan) return null
    const id = state.order.at(-1)
    const entry = id === undefined ? undefined : state.byId[id]
    if (previous.info.taskPlan) info.taskPlan = previous.info.taskPlan
    if (tail.entry === entry) return 'unchanged'
    const last = messages.at(-1)
    if (
      (entry?.kind === 'tool' || entry?.kind === 'compaction') &&
      last?.kind === 'tool' &&
      tail.entry?.kind === entry.kind &&
      this.cache.get(tail.entry) === last
    ) {
      // The rolling tool output window can drop its prefix. Send the complete projected row.
      const next = this.entry(entry, state.session.id)
      if (next?.kind !== 'tool' || next.anchor !== last.anchor) return null
      this.cache.set(entry, next)
      tail.entry = entry
      messages[messages.length - 1] = next
      if (sameWireMessage(last, next)) return 'unchanged'
      return { from: messages.length - 1, messages: [next] }
    }
    if (!entry || !last || wireLineage.get(last) !== entryTextLineage(entry)) return null
    let next: WireMessage
    if (entry.kind === 'agent' && last.kind === 'assistant') {
      next = { ...last, text: entry.markdown }
    } else if (entry.kind === 'thought' && last.kind === 'tool') {
      next = { ...last, body: entry.markdown }
    } else {
      return null
    }
    wireLineage.set(next, entryTextLineage(entry))
    const append = tryTailAppend(last, next, messages.length - 1, appended)
    if (!append) return null
    this.cache.set(entry, next)
    messages[messages.length - 1] = next
    tail.entry = entry
    return { from: messages.length, messages: [], append }
  }

  mapThread(
    state: ThreadState,
    info?: DisplayInfo,
    earlierPlan?: PlanEntry | null,
    planPanel?: LivePlanPanel,
  ): WireMessage[] {
    const messages: WireMessage[] = []
    let dynamic = false
    let plan = earlierPlan
    let current = true
    let turnUserIdx: number | null = null
    let turnLastAssistantIdx: number | null = null
    let turnEnded = false
    for (const id of state.order) {
      const entry = state.byId[id]
      if (!entry) continue
      if (entry.kind === 'turn_end') {
        if (!turnEnded) {
          turnEnded = true
          const wireEnd = projectTurnEnd(entry)
          if (wireEnd) {
            if (turnLastAssistantIdx !== null) {
              const target = messages[turnLastAssistantIdx]!
              if (target.kind === 'assistant') {
                const updated: WireMessage = { ...target, turnEnd: wireEnd }
                const lineage = wireLineage.get(target)
                if (lineage !== undefined) wireLineage.set(updated, lineage)
                messages[turnLastAssistantIdx] = updated
              }
            } else if (turnUserIdx !== null && wireEnd.stopReason !== 'end_turn') {
              const target = messages[turnUserIdx]!
              if (target.kind === 'user') {
                messages[turnUserIdx] = { ...target, turnEnd: wireEnd }
              }
            }
          }
        }
        continue
      }
      if (entry.kind === 'plan') {
        plan = entry
        current = true
      }
      if (entry.kind === 'user' && !entry.approval && !entry.steered) {
        if (!entry.from) current = false
        turnUserIdx = null
        turnLastAssistantIdx = null
        turnEnded = false
      } else if (entry.kind === 'notice' && entry.backgroundEnded) {
        // Background work ended and opens a new round; keep later turn_end off the earlier reply.
        turnUserIdx = null
        turnLastAssistantIdx = null
        turnEnded = false
      } else if (
        turnEnded &&
        (entry.kind === 'agent' ||
          entry.kind === 'tool' ||
          entry.kind === 'thought' ||
          entry.kind === 'compaction')
      ) {
        // Background wakeup continues without a new user message; start a fresh turn boundary.
        turnUserIdx = null
        turnLastAssistantIdx = null
        turnEnded = false
      }
      if (
        this.live &&
        entry.kind === 'tool' &&
        entry.permission &&
        this.permissionSessions.get(entry) !== state.session.id
      ) {
        this.cache.delete(entry)
        this.permissionSessions.set(entry, state.session.id)
      }
      // App grants are scoped to this turn and the current local permission epoch.
      if (entry.kind === 'computer_app') dynamic = true
      // A child can be announced after its entry or disappear while the parent stays open.
      if (
        (entry.kind === 'subagent' || entry.kind === 'session_started') &&
        !this.isChild?.(state.session.id, entry.sessionId)
      )
        continue
      let mapped = entry.kind === 'computer_app' ? undefined : this.cache.get(entry)
      if (mapped === undefined) {
        mapped = mapEntryUncached(
          entry,
          this.projectPath,
          this.live ? state.session.id : undefined,
          this.live && this.canOpenAuthorization,
          this.computerGeneration,
          this.reviewCapabilities,
        )
        if (this.live) this.anchored(mapped, state.session.id, entry.id)
        if (mapped !== null && (entry.kind === 'agent' || entry.kind === 'thought')) {
          wireLineage.set(mapped, entryTextLineage(entry))
        }
        this.cache.set(entry, mapped)
      }
      if (mapped !== null) {
        const idx = messages.length
        messages.push(mapped)
        if (entry.kind === 'user' && !entry.steered && mapped.kind === 'user') {
          turnUserIdx = idx
        } else if (
          entry.kind === 'agent' &&
          mapped.kind === 'assistant' &&
          mapped.text.trim().length > 0
        ) {
          turnLastAssistantIdx = idx
        }
      }
    }
    if (this.live && !dynamic) {
      const id = state.order.at(-1)
      this.tails.set(state, {
        messages,
        entry: id === undefined ? undefined : state.byId[id],
        earlierPlan: earlierPlan ?? null,
      })
    }
    // Plans belong to the header and board, even when their entries are on the loaded page.
    if (info && plan) {
      const at = plan.updatedAt
      info.taskPlan = {
        current,
        ...(typeof at === 'number' && Number.isSafeInteger(at) && at > 0 ? { updatedAt: at } : {}),
        body: planBody(plan),
        ...planPanel?.project(state, plan),
      }
    }
    return messages
  }
}

const VALID_STOP_REASONS: ReadonlySet<StopReason> = new Set([
  'end_turn',
  'cancelled',
  'max_tokens',
  'max_turn_requests',
  'refusal',
])

function projectTurnUsage(usage: TurnUsage): WireTurnUsage {
  return {
    models: usage.models.map((m) => ({
      model: m.model,
      input: m.input,
      output: m.output,
      ...(m.reasoning !== undefined && m.reasoning > 0 ? { reasoning: m.reasoning } : {}),
      cacheRead: m.cacheRead,
      cacheWrite: m.cacheWrite,
      costUsd: m.costUsd,
    })),
    costUsd: usage.costUsd,
    ...(usage.partialCost ? { partialCost: true as const } : {}),
    ...(usage.subscription !== undefined ? { subscription: usage.subscription } : {}),
  }
}

function projectTurnEnd(
  entry: Extract<ThreadEntry, { kind: 'turn_end' }>,
): WireTurnEnd | undefined {
  if (!VALID_STOP_REASONS.has(entry.stopReason)) return undefined
  const durationMs =
    typeof entry.durationMs === 'number' &&
    Number.isFinite(entry.durationMs) &&
    entry.durationMs >= 0
      ? entry.durationMs
      : 0
  const usage = entry.usage && isTurnUsage(entry.usage) ? projectTurnUsage(entry.usage) : undefined
  return {
    stopReason: entry.stopReason,
    durationMs,
    ...(usage ? { usage } : {}),
  }
}

function sameTurnUsage(a?: WireTurnUsage, b?: WireTurnUsage): boolean {
  if (a === b) return true
  if (!a || !b) return false
  if (
    a.costUsd !== b.costUsd ||
    a.partialCost !== b.partialCost ||
    a.subscription !== b.subscription ||
    a.models.length !== b.models.length
  ) {
    return false
  }
  for (let i = 0; i < a.models.length; i++) {
    const x = a.models[i]!
    const y = b.models[i]!
    if (
      x.model !== y.model ||
      x.input !== y.input ||
      x.output !== y.output ||
      x.reasoning !== y.reasoning ||
      x.cacheRead !== y.cacheRead ||
      x.cacheWrite !== y.cacheWrite ||
      x.costUsd !== y.costUsd
    ) {
      return false
    }
  }
  return true
}

function sameTurnEnd(a?: WireTurnEnd, b?: WireTurnEnd): boolean {
  if (a === b) return true
  if (!a || !b) return false
  return (
    a.stopReason === b.stopReason &&
    a.durationMs === b.durationMs &&
    sameTurnUsage(a.usage, b.usage)
  )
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
  if (a.kind !== b.kind || a.anchor !== b.anchor) return false
  switch (a.kind) {
    case 'user': {
      const other = b as typeof a
      return (
        a.text === other.text &&
        a.at === other.at &&
        a.deviceName === other.deviceName &&
        a.steered === other.steered &&
        a.noEdit === other.noEdit &&
        sameTurnEnd(a.turnEnd, other.turnEnd) &&
        isDeepStrictEqual(a.images, other.images)
      )
    }
    case 'assistant': {
      const other = b as typeof a
      if (a.text.length !== other.text.length) return false
      if (a.at !== other.at || !sameTurnEnd(a.turnEnd, other.turnEnd)) return false
      const lineageA = wireLineage.get(a)
      if (lineageA !== undefined && lineageA === wireLineage.get(other)) return true
      return a.text === other.text
    }
    case 'marker': {
      const other = b as typeof a
      return a.text === other.text && a.roundBreak === other.roundBreak
    }
    case 'subagent':
      return b.kind === 'subagent' && b.sessionId === a.sessionId
    case 'tool': {
      const other = b as typeof a
      if (a.title !== other.title || a.body.length !== other.body.length) return false
      if (a.info === undefined && other.info === undefined) {
        const lineageA = wireLineage.get(a)
        if (lineageA !== undefined && lineageA === wireLineage.get(other)) return true
      }
      return (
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
        a.binding === other.binding &&
        a.quickActions === other.quickActions &&
        a.form === other.form &&
        isDeepStrictEqual(a.authorization, other.authorization) &&
        a.answered === other.answered &&
        a.submitted === other.submitted &&
        isDeepStrictEqual(a.questions, other.questions) &&
        a.unsupported === other.unsupported &&
        a.result === other.result &&
        a.answer === other.answer &&
        sameOptions(a.options, other.options)
      )
    }
  }
}

export function mapSessionQueue(queue: readonly QueuedPrompt[], live = false): WireQueueItem[] {
  const items: WireQueueItem[] = []
  for (const item of queue) {
    if (item.approval) continue
    const text = userText(item.content, true) || item.comments?.text || ''
    // After a restart only a plain user message can be reconstructed from
    // the label. References, comments and sender metadata would be lost.
    const editable =
      live &&
      !item.from &&
      !item.device &&
      !item.channel &&
      !item.kettu &&
      !item.comments &&
      item.content.length === 1 &&
      item.content[0]!.type === 'text' &&
      text.length > 0 &&
      text.length <= MAX_PROMPT_CHARS
    items.push({ entry: item.id, text, ...(editable && { editable: true as const }) })
  }
  return items
}

export interface WirePendingInterSessionTask {
  id: string
  order: number
  summary: string
  enqueuedAt: number
  sourceLabel: string | null
  sourceHostName?: string
}

const MAX_WIRE_INTER_SESSION_TASKS = 50
const MAX_INTER_SESSION_TEXT_CHARS = 240
const MAX_INTER_SESSION_LABEL_CHARS = 120

function cleanSingleLineWire(value: string | null | undefined, limit: number): string {
  if (typeof value !== 'string') return ''
  return Array.from(value.replace(/\s+/g, ' ').trim())
    .filter((ch) => {
      const code = ch.codePointAt(0) ?? 0
      return code >= 0x20 && code !== 0x7f && (code < 0x80 || code > 0x9f)
    })
    .slice(0, limit)
    .join('')
}

export function mapPendingInterSession(
  tasks: readonly PendingInterSessionTask[] | undefined,
): WirePendingInterSessionTask[] {
  if (!Array.isArray(tasks) || tasks.length === 0) return []
  const out: WirePendingInterSessionTask[] = []
  for (const task of tasks.slice(0, MAX_WIRE_INTER_SESSION_TASKS)) {
    if (!task || typeof task.id !== 'string' || !task.id) continue
    const order = Number.isInteger(task.order) && task.order > 0 ? task.order : out.length + 1
    const enqueuedAt =
      typeof task.enqueuedAt === 'number' && Number.isFinite(task.enqueuedAt)
        ? Math.trunc(task.enqueuedAt)
        : 0
    const sourceLabel = cleanSingleLineWire(task.sourceLabel, MAX_INTER_SESSION_LABEL_CHARS) || null
    const sourceHostName = cleanSingleLineWire(task.sourceHostName, MAX_INTER_SESSION_LABEL_CHARS)
    out.push({
      id: task.id.slice(0, MAX_ENTRY_ID_CHARS),
      order,
      summary: cleanSingleLineWire(task.summary, MAX_INTER_SESSION_TEXT_CHARS),
      enqueuedAt,
      sourceLabel,
      ...(sourceHostName ? { sourceHostName } : {}),
    })
  }
  return out
}

export function sameWirePendingInterSession(
  a: readonly WirePendingInterSessionTask[] | undefined,
  b: readonly WirePendingInterSessionTask[] | undefined,
): boolean {
  const left = a ?? []
  const right = b ?? []
  if (left === right) return true
  if (left.length !== right.length) return false
  for (let i = 0; i < left.length; i++) {
    const x = left[i]!
    const y = right[i]!
    if (
      x.id !== y.id ||
      x.order !== y.order ||
      x.summary !== y.summary ||
      x.enqueuedAt !== y.enqueuedAt ||
      x.sourceLabel !== y.sourceLabel ||
      x.sourceHostName !== y.sourceHostName
    ) {
      return false
    }
  }
  return true
}

export function sameWireQueue(a: readonly WireQueueItem[], b: readonly WireQueueItem[]): boolean {
  if (a === b) return true
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (
      a[i]!.entry !== b[i]!.entry ||
      a[i]!.text !== b[i]!.text ||
      a[i]!.editable !== b[i]!.editable
    )
      return false
  }
  return true
}

export type DisplaySwarmStatus = 'active' | 'idle' | 'done'
export type DisplaySwarmSource = 'disk' | 'acp_fallback'
export type DisplaySwarmRole = 'coordinator' | 'worker' | 'verifier' | 'monitor'
export type DisplaySwarmMemberState = 'working' | 'waiting' | 'stopped' | 'killed'
export type DisplaySwarmWorkspaceMode = 'inherit' | 'share' | 'branch'
export type DisplaySwarmPostKind = 'brief' | 'done' | 'stall' | 'normal'
export type DisplaySwarmWorkstreamStatus = 'pending' | 'active' | 'done'
export type DisplaySwarmColor = SwarmMemberColorKey

export interface DisplaySwarmMember {
  name: string
  role: DisplaySwarmRole
  state: DisplaySwarmMemberState
  quotaPaused?: boolean
  model: string | null
  workspaceMode: DisplaySwarmWorkspaceMode
  channels: string[]
  lastReadSeq: number
  lastPostSeq: number
  summary?: string
  color: DisplaySwarmColor
}

export interface DisplaySwarmPost {
  seq: number
  agent: string
  text: string
  at?: string
  kind: DisplaySwarmPostKind
  channel: string
  mentions: string[]
  refs: number[]
}

export interface DisplaySwarmWorkstream {
  id: string
  title: string
  goal?: string
  members: string[]
  doneCount: number
  totalCount: number
  status: DisplaySwarmWorkstreamStatus
}

export interface DisplaySwarmOverview {
  goal?: string
  doneCount: number
  totalCount: number
  streams: DisplaySwarmWorkstream[]
}

export interface DisplaySwarmWorker {
  name: string
  role: Exclude<DisplaySwarmRole, 'coordinator'>
  model: string | null
  workspaceMode: DisplaySwarmWorkspaceMode
  killed: boolean
  directPromptable: boolean
}

export interface DisplaySwarm {
  title: string
  status: DisplaySwarmStatus
  source: DisplaySwarmSource
  members: DisplaySwarmMember[]
  totalMembers: number
  posts: DisplaySwarmPost[]
  totalPosts: number
  channels: string[]
  overview: DisplaySwarmOverview
  worker?: DisplaySwarmWorker
}

const MAX_SWARM_TITLE = 160
const MAX_SWARM_GOAL = 280
const MAX_SWARM_NAME = 64
const MAX_SWARM_MODEL = 80
const MAX_SWARM_SUMMARY = 240
const MAX_SWARM_POST_TEXT = 1_200
const MAX_SWARM_MEMBERS = 48
const MAX_SWARM_POSTS = 120
const MAX_SWARM_CHANNELS = 24
const MAX_SWARM_STREAMS = 24
const MAX_SWARM_STREAM_MEMBERS = 32
const MAX_SWARM_MENTIONS = 16
const MAX_SWARM_REFS = 16

const SWARM_STATUSES = new Set<DisplaySwarmStatus>(['active', 'idle', 'done'])
const SWARM_SOURCES = new Set<DisplaySwarmSource>(['disk', 'acp_fallback'])
const SWARM_ROLES = new Set<DisplaySwarmRole>(['coordinator', 'worker', 'verifier', 'monitor'])
const SWARM_MEMBER_STATES = new Set<DisplaySwarmMemberState>([
  'working',
  'waiting',
  'stopped',
  'killed',
])
const SWARM_WORKSPACE_MODES = new Set<DisplaySwarmWorkspaceMode>(['inherit', 'share', 'branch'])
const SWARM_POST_KINDS = new Set<DisplaySwarmPostKind>(['brief', 'done', 'stall', 'normal'])
const SWARM_STREAM_STATUSES = new Set<DisplaySwarmWorkstreamStatus>(['pending', 'active', 'done'])

const swarmSnapshotCache = new WeakMap<object, DisplaySwarm | null>()
const swarmWorkerCache = new WeakMap<object, DisplaySwarmWorker | null>()
const swarmCombinedCache = new WeakMap<object, WeakMap<object, DisplaySwarm | null>>()

function clipChars(text: string, maxChars: number): string {
  const chars = Array.from(text)
  if (chars.length <= maxChars) return text
  return `${chars.slice(0, maxChars).join('').trimEnd()}…`
}

function stripLoneSurrogates(text: string): string {
  let out = ''
  for (let i = 0; i < text.length; i++) {
    const code = text.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdbff) {
      const next = i + 1 < text.length ? text.charCodeAt(i + 1) : 0
      if (next >= 0xdc00 && next <= 0xdfff) {
        out += text[i]! + text[i + 1]!
        i++
      }
      continue
    }
    if (code >= 0xdc00 && code <= 0xdfff) continue
    out += text[i]!
  }
  return out
}

function swarmLine(value: unknown, maxChars: number): string | undefined {
  if (typeof value !== 'string') return undefined
  const clean = stripLoneSurrogates(value)
    .replace(/\p{Cc}+/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (!clean) return undefined
  return clipChars(clean, maxChars)
}

function swarmBody(value: unknown, maxChars: number): string {
  if (typeof value !== 'string') return ''
  const clean = stripLoneSurrogates(value)
    .replace(/\r\n?/g, '\n')
    .replace(/\p{Cc}/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ''))
    .trim()
  if (!clean) return ''
  return clipChars(clean, maxChars)
}

function swarmNonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function formatSwarmClock(raw: unknown, naiveOffsetMs: number | null): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > 64) return undefined
  if (/^\d{1,2}:\d{2}(?::\d{2})?$/.test(trimmed)) return trimmed.slice(0, 5)
  let parsed: number | null = null
  if (naiveOffsetMs !== null) {
    const naiveUtcMs = parseNaiveSwarmTimestampAsUtc(trimmed)
    if (naiveUtcMs !== null) parsed = naiveUtcMs - naiveOffsetMs
  }
  if (parsed === null) parsed = parseExplicitUtcTimestamp(trimmed)
  if (parsed === null) {
    let fallback = Date.parse(trimmed)
    if (!Number.isFinite(fallback) && /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}/.test(trimmed)) {
      fallback = Date.parse(trimmed.replace(' ', 'T'))
    }
    if (!Number.isFinite(fallback)) return undefined
    parsed = fallback
  }
  const date = new Date(parsed)
  return `${String(date.getHours()).padStart(2, '0')}:${String(date.getMinutes()).padStart(2, '0')}`
}

function projectSwarmWorker(raw: SwarmMemberInfo | null | undefined): DisplaySwarmWorker | null {
  if (!raw || typeof raw !== 'object') return null
  const cached = swarmWorkerCache.get(raw)
  if (cached !== undefined) return cached
  const name = swarmLine(raw.name, MAX_SWARM_NAME)
  const role =
    raw.role === 'worker' || raw.role === 'verifier' || raw.role === 'monitor' ? raw.role : null
  const workspaceMode = SWARM_WORKSPACE_MODES.has(raw.workspaceMode) ? raw.workspaceMode : 'inherit'
  if (
    !name ||
    !role ||
    typeof raw.killed !== 'boolean' ||
    typeof raw.directPromptable !== 'boolean'
  ) {
    swarmWorkerCache.set(raw, null)
    return null
  }
  const model = raw.model === null ? null : (swarmLine(raw.model, MAX_SWARM_MODEL) ?? null)
  const projected: DisplaySwarmWorker = {
    name,
    role,
    model,
    workspaceMode,
    killed: raw.killed,
    directPromptable: raw.directPromptable,
  }
  swarmWorkerCache.set(raw, projected)
  return projected
}

function projectSwarmSnapshot(raw: SwarmSnapshot | null | undefined): DisplaySwarm | null {
  if (!raw || typeof raw !== 'object') return null
  const cached = swarmSnapshotCache.get(raw)
  if (cached !== undefined) return cached

  if (
    !SWARM_STATUSES.has(raw.status) ||
    !SWARM_SOURCES.has(raw.source) ||
    !Array.isArray(raw.members) ||
    !Array.isArray(raw.posts) ||
    !Array.isArray(raw.channels) ||
    !raw.overview ||
    typeof raw.overview !== 'object' ||
    !Array.isArray(raw.overview.streams)
  ) {
    swarmSnapshotCache.set(raw, null)
    return null
  }

  // Only whitelist display fields; never forward conversationId, sessionId, swarmId, or paths.
  const validRawMembers: {
    name: string
    role: DisplaySwarmRole
    state: DisplaySwarmMemberState
    quotaPaused?: boolean
    model: string | null
    workspaceMode: DisplaySwarmWorkspaceMode
    channels: string[]
    lastReadSeq: number
    lastPostSeq: number
    summary?: string
  }[] = []
  const seenMembers = new Set<string>()
  for (const item of raw.members) {
    if (!item || typeof item !== 'object') continue
    const name = swarmLine(item.name, MAX_SWARM_NAME)
    if (!name) continue
    const key = name.toLowerCase()
    if (seenMembers.has(key)) continue
    if (!SWARM_ROLES.has(item.role) || !SWARM_MEMBER_STATES.has(item.state)) continue
    seenMembers.add(key)
    const channels: string[] = []
    if (Array.isArray(item.channels)) {
      const seenCh = new Set<string>()
      for (const ch of item.channels) {
        const cleanCh = swarmLine(ch, MAX_SWARM_NAME)
        if (!cleanCh || seenCh.has(cleanCh)) continue
        seenCh.add(cleanCh)
        channels.push(cleanCh)
        if (channels.length >= MAX_SWARM_CHANNELS) break
      }
    }
    const summary = swarmLine(item.summary, MAX_SWARM_SUMMARY)
    validRawMembers.push({
      name,
      role: item.role,
      state: item.state,
      ...(item.quotaPaused === true ? { quotaPaused: true } : {}),
      model: item.model === null ? null : (swarmLine(item.model, MAX_SWARM_MODEL) ?? null),
      workspaceMode: SWARM_WORKSPACE_MODES.has(item.workspaceMode) ? item.workspaceMode : 'inherit',
      channels,
      lastReadSeq: swarmNonNegInt(item.lastReadSeq),
      lastPostSeq: swarmNonNegInt(item.lastPostSeq),
      ...(summary ? { summary } : {}),
    })
  }
  const colorMap = assignSwarmMemberColors(validRawMembers)
  const members: DisplaySwarmMember[] = validRawMembers.slice(0, MAX_SWARM_MEMBERS).map((m) => ({
    ...m,
    color: swarmMemberColorOf(colorMap, m.name),
  }))

  const sortedPosts = raw.posts
    .filter(
      (p) =>
        p &&
        typeof p === 'object' &&
        typeof p.seq === 'number' &&
        Number.isSafeInteger(p.seq) &&
        p.seq > 0 &&
        SWARM_POST_KINDS.has(p.kind),
    )
    .sort((a, b) => a.seq - b.seq)

  const createdAtMs = parseExplicitUtcTimestamp(raw.createdAt)
  let naiveOffsetMs: number | null = null
  if (createdAtMs !== null) {
    for (const post of sortedPosts) {
      const naiveMs = parseNaiveSwarmTimestampAsUtc(post.time)
      if (naiveMs !== null) {
        naiveOffsetMs = inferSwarmNaiveTimezoneOffsetMs(naiveMs, createdAtMs, 'after')
        break
      }
    }
  }

  const tailPosts =
    sortedPosts.length > MAX_SWARM_POSTS
      ? sortedPosts.slice(sortedPosts.length - MAX_SWARM_POSTS)
      : sortedPosts
  const posts: DisplaySwarmPost[] = []
  for (const post of tailPosts) {
    const agent = swarmLine(post.agent, MAX_SWARM_NAME)
    if (!agent) continue
    const channel = swarmLine(post.channel, MAX_SWARM_NAME) ?? DEFAULT_SWARM_CHANNEL
    const mentions: string[] = []
    if (Array.isArray(post.mentions)) {
      const seen = new Set<string>()
      for (const m of post.mentions) {
        const clean = swarmLine(m, MAX_SWARM_NAME)
        if (!clean || seen.has(clean)) continue
        seen.add(clean)
        mentions.push(clean)
        if (mentions.length >= MAX_SWARM_MENTIONS) break
      }
    }
    const refs: number[] = []
    if (Array.isArray(post.refs)) {
      const seen = new Set<number>()
      for (const r of post.refs) {
        if (typeof r !== 'number' || !Number.isSafeInteger(r) || r <= 0 || seen.has(r)) continue
        seen.add(r)
        refs.push(r)
        if (refs.length >= MAX_SWARM_REFS) break
      }
    }
    const at = formatSwarmClock(post.time, naiveOffsetMs)
    posts.push({
      seq: post.seq,
      agent,
      text: swarmBody(post.text, MAX_SWARM_POST_TEXT),
      ...(at ? { at } : {}),
      kind: post.kind,
      channel,
      mentions,
      refs,
    })
  }

  const channels: string[] = []
  const seenChannels = new Set<string>()
  for (const ch of raw.channels) {
    const clean = swarmLine(ch, MAX_SWARM_NAME)
    if (!clean || seenChannels.has(clean)) continue
    seenChannels.add(clean)
    channels.push(clean)
    if (channels.length >= MAX_SWARM_CHANNELS) break
  }

  const streams: DisplaySwarmWorkstream[] = []
  for (const stream of raw.overview.streams) {
    if (!stream || typeof stream !== 'object') continue
    if (!SWARM_STREAM_STATUSES.has(stream.status)) continue
    const id = swarmLine(stream.id, MAX_SWARM_NAME)
    const title = swarmLine(stream.title, MAX_SWARM_TITLE)
    if (!id || !title) continue
    const goal = swarmLine(stream.goal, MAX_SWARM_GOAL)
    const streamMembers: string[] = []
    if (Array.isArray(stream.members)) {
      const seen = new Set<string>()
      for (const name of stream.members) {
        const clean = swarmLine(name, MAX_SWARM_NAME)
        if (!clean || seen.has(clean)) continue
        seen.add(clean)
        streamMembers.push(clean)
        if (streamMembers.length >= MAX_SWARM_STREAM_MEMBERS) break
      }
    }
    streams.push({
      id,
      title,
      ...(goal ? { goal } : {}),
      members: streamMembers,
      doneCount: swarmNonNegInt(stream.doneCount),
      totalCount: swarmNonNegInt(stream.totalCount),
      status: stream.status,
    })
    if (streams.length >= MAX_SWARM_STREAMS) break
  }

  const overviewGoal = swarmLine(raw.overview.goal, MAX_SWARM_GOAL)
  const projected: DisplaySwarm = {
    title: swarmLine(raw.title, MAX_SWARM_TITLE) ?? '',
    status: raw.status,
    source: raw.source,
    members,
    totalMembers: validRawMembers.length,
    posts,
    totalPosts: sortedPosts.length,
    channels,
    overview: {
      ...(overviewGoal ? { goal: overviewGoal } : {}),
      doneCount: swarmNonNegInt(raw.overview.doneCount),
      totalCount: swarmNonNegInt(raw.overview.totalCount),
      streams,
    },
  }
  swarmSnapshotCache.set(raw, projected)
  return projected
}

/**
 * Memoized, whitelist-only projection of `SessionView.swarm` and `SessionView.subagent.swarmMember`.
 * Keeps unchanged references O(1) across streaming tokens and never forwards raw session/conversation IDs.
 */
export function displaySwarm(
  session: Pick<SessionView, 'swarm' | 'subagent'>,
): DisplaySwarm | undefined {
  const rawSnapshot = session.swarm ?? null
  const rawWorker = session.subagent?.swarmMember ?? null
  if (!rawSnapshot && !rawWorker) return undefined

  if (rawSnapshot && !rawWorker) {
    return projectSwarmSnapshot(rawSnapshot) ?? undefined
  }
  if (!rawSnapshot && rawWorker) {
    let byWorker = swarmCombinedCache.get(rawWorker)
    if (byWorker?.has(rawWorker)) return byWorker.get(rawWorker) ?? undefined
    const worker = projectSwarmWorker(rawWorker)
    const projected: DisplaySwarm | null = worker
      ? {
          title: '',
          status: worker.killed ? 'done' : 'active',
          source: 'disk',
          members: [],
          totalMembers: 0,
          posts: [],
          totalPosts: 0,
          channels: [],
          overview: { doneCount: 0, totalCount: 0, streams: [] },
          worker,
        }
      : null
    if (!byWorker) {
      byWorker = new WeakMap()
      swarmCombinedCache.set(rawWorker, byWorker)
    }
    byWorker.set(rawWorker, projected)
    return projected ?? undefined
  }

  // Both snapshot and worker metadata present.
  let byWorker = swarmCombinedCache.get(rawSnapshot!)
  if (byWorker?.has(rawWorker!)) return byWorker.get(rawWorker!) ?? undefined
  const base = projectSwarmSnapshot(rawSnapshot)
  const worker = projectSwarmWorker(rawWorker)
  const projected: DisplaySwarm | null = base
    ? worker
      ? { ...base, worker }
      : base
    : worker
      ? {
          title: '',
          status: worker.killed ? 'done' : 'active',
          source: 'disk',
          members: [],
          totalMembers: 0,
          posts: [],
          totalPosts: 0,
          channels: [],
          overview: { doneCount: 0, totalCount: 0, streams: [] },
          worker,
        }
      : null
  if (!byWorker) {
    byWorker = new WeakMap()
    swarmCombinedCache.set(rawSnapshot!, byWorker)
  }
  byWorker.set(rawWorker!, projected)
  return projected ?? undefined
}

function hasSwarmSlashCommand(commands: SessionView['commands'] | undefined): boolean {
  if (!Array.isArray(commands)) return false
  return commands.some(
    (cmd) =>
      cmd !== null &&
      typeof cmd === 'object' &&
      typeof cmd.name === 'string' &&
      cmd.name.trim().toLowerCase() === 'swarm',
  )
}

const backgroundDigestCache = new WeakMap<object, string | undefined>()

function displayBackgroundDigest(background: SessionView['background']): string | undefined {
  if (!Array.isArray(background) || background.length === 0) return undefined
  if (backgroundDigestCache.has(background)) return backgroundDigestCache.get(background)
  const hash = createHash('sha256')
  let count = 0
  for (const task of background) {
    if (!task || typeof task !== 'object' || typeof task.id !== 'string' || !task.id) continue
    count++
    hash.update(
      JSON.stringify([
        task.id,
        task.kind,
        task.status,
        task.startedAt,
        task.endedAt ?? null,
        task.entryId ?? null,
        task.stopCapability ?? null,
        task.outputReadable ?? null,
        task.daemon === true,
        task.schedule?.mode ?? null,
        typeof task.summary === 'string' && task.summary.length > 0,
      ]),
    )
    hash.update('\n')
  }
  const digest = count > 0 ? hash.digest('hex').slice(0, 16) : undefined
  backgroundDigestCache.set(background, digest)
  return digest
}

export type DisplayCacheDropReason = 'model_changed' | 'compacted' | 'expired'

export interface DisplayCacheDrop {
  at: number
  baselineShare: number
  currentShare: number
  baselineCacheRead: number
  currentCacheRead: number
  currentTotalInput: number
  missedTokens: number
  reason: DisplayCacheDropReason | null
  extraCostUsd: number | null
}

const CACHE_DROP_REASONS = new Set<DisplayCacheDropReason>([
  'model_changed',
  'compacted',
  'expired',
])
const CACHE_DROP_MIN_EXTRA_COST_USD = 0.01
const CACHE_DROP_MAX_EXTRA_COST_USD = 1_000_000

function finiteShare(value: unknown): number | null {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 1
    ? value
    : null
}

function nonNegInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

export function displayCacheDrop(raw: SessionView['cacheDrop']): DisplayCacheDrop | null {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return null
  const at =
    typeof raw.at === 'number' && Number.isSafeInteger(raw.at) && raw.at > 0 ? raw.at : null
  const baselineShare = finiteShare(raw.baselineShare)
  const currentShare = finiteShare(raw.currentShare)
  const baselineCacheRead = nonNegInt(raw.baselineCacheRead)
  const currentCacheRead = nonNegInt(raw.currentCacheRead)
  const currentTotalInput = nonNegInt(raw.currentTotalInput)
  const missedTokens = nonNegInt(raw.missedTokens)
  if (
    at === null ||
    baselineShare === null ||
    currentShare === null ||
    baselineCacheRead === null ||
    currentCacheRead === null ||
    currentTotalInput === null ||
    missedTokens === null ||
    currentTotalInput <= 0 ||
    baselineCacheRead <= 0 ||
    currentCacheRead > currentTotalInput ||
    missedTokens > currentTotalInput
  ) {
    return null
  }
  const reason =
    typeof raw.reason === 'string' && CACHE_DROP_REASONS.has(raw.reason as DisplayCacheDropReason)
      ? (raw.reason as DisplayCacheDropReason)
      : null
  const extraCostUsd =
    typeof raw.extraCostUsd === 'number' &&
    Number.isFinite(raw.extraCostUsd) &&
    raw.extraCostUsd >= CACHE_DROP_MIN_EXTRA_COST_USD &&
    raw.extraCostUsd <= CACHE_DROP_MAX_EXTRA_COST_USD
      ? raw.extraCostUsd
      : null
  return {
    at,
    baselineShare,
    currentShare,
    baselineCacheRead,
    currentCacheRead,
    currentTotalInput,
    missedTokens,
    reason,
    extraCostUsd,
  }
}

// Limit the UI replica to display values. Full choices, paths, environment,
// commands and connection settings stay in the host.
export interface DisplayInfo {
  status?: SessionStatus
  subagentCanCancel?: true
  fullAccess?: boolean
  modeLook?: 'asks' | 'edits' | 'plan' | 'auto' | 'full'
  collaboration?: 'default' | 'plan'
  title: string | null
  createdAt: number
  updatedAt: number
  turnStartedAt: number | null
  thinkingTokens?: number
  outputRate?: number
  firstTokenMs?: number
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
  taskPlan?: PlanPanelData & { current: boolean; updatedAt?: number; body: string }
  cacheExpiry?: ReturnType<typeof displayCacheExpiry>
  cacheDrop?: DisplayCacheDrop | null
  interruption?: WireInterruption | null
  swarmSupported?: boolean
  swarm?: DisplaySwarm
  backgroundDigest?: string
}

export function displayInfo(
  session: SessionView,
  plan: DisplayPlan | null = null,
  accountKind: PreviewPlan['accountKind'] = null,
): DisplayInfo {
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
  const cacheExpiry = displayCacheExpiry(session, accountKind)
  const cacheDrop = displayCacheDrop(session.cacheDrop)
  const interruption = projectInterruption(session)
  const swarmSupported = hasSwarmSlashCommand(session.commands)
  const swarm = displaySwarm(session)
  const speed = session.speed
  const timed =
    speed?.turn &&
    speed.last &&
    speed.turn.since === session.turnStartedAt &&
    speed.turn.requests > 0 &&
    speed.turn.ms > 0
  const reading = timed ? displaySpeed(speed) : null
  const first = timed ? speed.last.firstTokenMs : null
  const thinking = session.thinkingTokens
  const backgroundDigest = displayBackgroundDigest(session.background)
  return {
    title: session.title,
    createdAt: session.createdAt,
    updatedAt: session.updatedAt,
    turnStartedAt: session.turnStartedAt ?? null,
    ...(typeof thinking === 'number' && Number.isSafeInteger(thinking) && thinking > 0
      ? { thinkingTokens: thinking }
      : {}),
    ...(reading && Number.isFinite(reading.rate) && reading.rate > 0 && !reading.approx
      ? { outputRate: reading.rate }
      : {}),
    ...(typeof first === 'number' && Number.isFinite(first) && first >= 0
      ? { firstTokenMs: first }
      : {}),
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
    ...(cacheExpiry ? { cacheExpiry } : {}),
    ...(cacheDrop ? { cacheDrop } : {}),
    ...(interruption ? { interruption } : {}),
    ...(session.origin === 'subagent' && session.subagent?.canCancel === true
      ? { subagentCanCancel: true as const }
      : {}),
    ...(swarmSupported ? { swarmSupported: true } : {}),
    ...(swarm ? { swarm } : {}),
    ...(backgroundDigest ? { backgroundDigest } : {}),
  }
}

function sameInfo(a: DisplayInfo, b: DisplayInfo): boolean {
  return (
    a.status === b.status &&
    a.subagentCanCancel === b.subagentCanCancel &&
    a.fullAccess === b.fullAccess &&
    a.modeLook === b.modeLook &&
    a.collaboration === b.collaboration &&
    a.title === b.title &&
    a.createdAt === b.createdAt &&
    a.updatedAt === b.updatedAt &&
    a.turnStartedAt === b.turnStartedAt &&
    a.thinkingTokens === b.thinkingTokens &&
    a.outputRate === b.outputRate &&
    a.firstTokenMs === b.firstTokenMs &&
    a.suggestion === b.suggestion &&
    a.model === b.model &&
    a.effort === b.effort &&
    a.mode === b.mode &&
    a.contextPercent === b.contextPercent &&
    a.contextUsed === b.contextUsed &&
    a.contextSize === b.contextSize &&
    a.swarmSupported === b.swarmSupported &&
    a.backgroundDigest === b.backgroundDigest &&
    (a.swarm === b.swarm || isDeepStrictEqual(a.swarm, b.swarm)) &&
    isDeepStrictEqual(a.context, b.context) &&
    isDeepStrictEqual(a.usage, b.usage) &&
    isDeepStrictEqual(a.plan, b.plan) &&
    isDeepStrictEqual(a.taskPlan, b.taskPlan) &&
    isDeepStrictEqual(a.cacheExpiry ?? null, b.cacheExpiry ?? null) &&
    isDeepStrictEqual(a.cacheDrop ?? null, b.cacheDrop ?? null) &&
    isDeepStrictEqual(a.interruption ?? null, b.interruption ?? null)
  )
}

export interface SentThreadSnapshot {
  info: DisplayInfo
  messages: WireMessage[]
  running: boolean
  more: boolean
  queue: WireQueueItem[]
  paused: boolean
  pendingInterSession?: WirePendingInterSessionTask[]
}

/**
 * Computes the minimal tail replacement `{ from, messages }` from `previous` to `next` so every
 * emitted frame satisfies `previous.slice(0, from).concat(messages) deepEquals next`. When
 * `allowAppend` is true and the first changed row is a pure well-formed suffix append onto an
 * `assistant` or `Thinking` message with the same anchor, emits an `append` delta instead of
 * resending the accumulated text. Also returns an empty-tail delta whenever only display
 * metadata, `running`, `more`, `queue`, or `paused` changed.
 */
export function diffThreadMessages(
  previous: SentThreadSnapshot | null,
  next: SentThreadSnapshot,
  forceFull = false,
  allowAppend = false,
): ThreadDiff | null {
  if (forceFull || previous === null) {
    return { from: 0, messages: next.messages }
  }
  const limit = Math.min(previous.messages.length, next.messages.length)
  let common = previous.messages === next.messages ? limit : 0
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
    sameWireQueue(previous.queue, next.queue) &&
    sameWirePendingInterSession(previous.pendingInterSession, next.pendingInterSession)
  ) {
    return null
  }
  if (allowAppend && common < limit) {
    const append = tryTailAppend(previous.messages[common]!, next.messages[common]!, common)
    if (append) {
      let tailFrom = common + 1
      while (
        tailFrom < limit &&
        sameWireMessage(previous.messages[tailFrom]!, next.messages[tailFrom]!)
      ) {
        tailFrom++
      }
      return {
        from: tailFrom,
        messages: next.messages.slice(tailFrom),
        append,
      }
    }
  }
  return {
    from: common,
    messages: next.messages.slice(common),
  }
}
