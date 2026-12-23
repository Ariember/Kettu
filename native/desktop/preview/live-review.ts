// Live review service for GPUI --live mode. Re-validates displayed thread review cards
// via anchor lookup, digest verification, and explicit decision whitelisting before
// calling strictly typed host RPCs.
import { randomBytes } from 'node:crypto'
import { ARTIFACT_ID } from '@shared/artifacts'
import { botDeliveryMerged, botDeliveryWaits, type BotDeliveryAction } from '@shared/bot-delivery'
import {
  BOT_CHANNEL_REPLY_CHARS,
  BOT_GRANT_LEVELS,
  DEFAULT_BOT_LIMITS,
  type BotCreatedBy,
  type BotGrant,
  type BotGrantLevel,
  type BotHostProjectMode,
  type BotLimits,
} from '@shared/bots'
import {
  GENUI_KEY_PATTERN,
  validateGenUiHtml,
  validateGenUiState,
  type GenUiState,
} from '@shared/genui'
import {
  HANDLE,
  LISTING_NOTES_CHARS,
  PUBLISH_VISIBILITIES,
  type PublishVisibility,
} from '@shared/market-publish'
import { PortRequestError } from '@shared/port-rpc'
import type { SshLeaseDurationMinutes } from '@shared/ssh-vault'
import {
  sessionReportFrom,
  type FormField,
  type FormValues,
  type QuestionAnswer,
  type ThreadEntry,
} from '@shared/thread'
import type { ServiceContext } from './live-services'
import type { ReportAccess } from './live-account'
import type { LiveDiagnostics } from './live-diagnostics'
import { openSystemBrowser } from './live-market-calls'
import {
  LiveReviewHtmlManager,
  parseHtmlReviewRequest,
  type LiveReviewHtmlOptions,
  type ParsedHtmlReviewRequest,
  type WireGenUiHtmlAnswerResult,
  type WireGenUiHtmlCancelResult,
  type WireGenUiHtmlOpenResult,
} from './live-review-html'
import {
  loadDecisionMedia,
  openDecisionHtml,
  parseDecisionMediaRequest,
  type ParsedDecisionMediaRequest,
  type SessionBlobReader,
  type WireDecisionHtmlResult,
  type WireDecisionMediaResult,
} from './live-review-media'
import { parseEntryId, PreviewError, toSafeErrorCode } from './protocol'
import { parseDecisionNote } from './review-decisions'
import {
  projectReviewEntry,
  reviewProjectHelpers,
  type ComputerReviewScope,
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
  'optionId',
  'note',
  'actionId',
  'state',
  'durationMinutes',
  'canary',
  'canaryAlias',
  'level',
  'projectMode',
  'projectIndices',
  'text',
  'visibility',
  'notes',
  'handle',
  'answers',
  'values',
])
const PREVIEW_KEYS = new Set(['action', 'anchor', 'digest', 'state'])
const PROMOTE_KEYS = new Set(['action', 'anchor', 'digest', 'state'])
const FILE_ACCESS_OP_KEYS = new Set(['action', 'anchor', 'digest', 'op'])
const REPORT_SAVE_KEYS = new Set(['action', 'anchor', 'digest', 'saveToken'])
const BOT_LINK_KEYS = new Set(['action', 'anchor', 'digest', 'target'])
const BOT_LINK_TARGET_RE =
  /^(?:open_bot|open_session|copy_session|edit_create|open_memory|open_task|save_workflow|publish_workflow|(?:dispatch|job|handoff_file|deliverable):(?:0|[1-9]\d?))$/
const REPORT_SAVE_TTL_MS = 10 * 60 * 1000
const MAX_REPORT_SAVE_TOKENS = 8
const HEX_64_RE = /^[a-f0-9]{64}$/
const FORBIDDEN_KEYS = new Set(['__proto__', 'constructor', 'prototype'])
const FORBIDDEN_ID_RE = /[\p{Cc}\ud800-\udfff]/u
// Allow tabs and newlines in multiline user text; reject NUL, other control chars, and lone surrogates.
// eslint-disable-next-line no-control-regex
const FORBIDDEN_TEXT_RE = /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u
const MAX_OPTION_ID_CHARS = 128
const MAX_BOT_PROJECT_INDICES = 32
const MAX_WORK_ANSWERS = 16
const MAX_WORK_ANSWER_CHARS = 10_000
const MAX_WORK_FORM_FIELDS = 32
const MAX_WORK_FORM_LIST = 100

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
  reportOutcome?: 'sent' | 'saved' | 'save_required'
  reportId?: string
  saveToken?: string
  zipBase64?: string
  fallbackReason?: string
}

export interface WireProblemReportCancelResult {
  ok: true
  cancelled: true
  anchor: string
  digest: string
}

export interface ReviewServiceOptions {
  computer?: Pick<import('./live-desktop-preferences').LocalComputer, 'generation' | 'canApprove'>
  enableComputerUse?: () => Promise<void>
  diagnostics?: LiveDiagnostics
  reportAccess?: () => Promise<ReportAccess | null>
  submitProblemReport?: (input: { sessionId: string; entryId: string }) => Promise<void>
  openFileAccessSettings?: () => Promise<void>
  openExternalUrl?: (url: string, signal: AbortSignal) => Promise<void>
  readSessionBlob?: SessionBlobReader
  platform?: NodeJS.Platform
  remoteWorkspace?: boolean
  allowLocalHtmlWindow?: boolean
  htmlWindow?: Omit<LiveReviewHtmlOptions, 'allowLocalHtmlWindow'>
}

export type {
  WireGenUiHtmlAnswerResult,
  WireGenUiHtmlCancelResult,
  WireGenUiHtmlOpenResult,
} from './live-review-html'
export type { WireDecisionHtmlResult, WireDecisionMediaResult } from './live-review-media'

export interface WireFileAccessOpResult {
  ok: true
  fileAccessOp: 'openSettings' | 'reopen'
  anchor: string
  digest: string
}

export interface WireBotCreatePrefill {
  sessionId: string
  entryId: string
  name: string
  handle: string
  description: string
  avatar: {
    kind: 'preset' | 'monogram'
    preset?: string
    palette?: string
    text?: string
  }
  agentId: string
  model: string | null
  effort: string | null
  roleMarkdown: string
  grants: BotGrant[]
  limits: BotLimits
  showWorkInProjects: boolean
  createdBy?: BotCreatedBy
}

export interface WireOpenMemoryTarget {
  layer: 'global' | 'project' | 'bot'
  project?: string
  botId?: string
  entryId?: string
}

export interface WireBotLinkResult {
  ok: true
  botLink: true
  anchor: string
  digest: string
  openBotId?: string
  openSessionId?: string
  openTaskId?: string
  openArtifactId?: string
  openUrl?: string
  savedWorkflow?: {
    id: string
    name: string
    usable: boolean
  }
  publishAsked?: true
  copied?: true
  revealedFile?: string
  openBotSpacePath?: string
  editBotCreate?: WireBotCreatePrefill
  openMemory?: WireOpenMemoryTarget
}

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
  optionId?: string
  note?: string
  actionId?: string
  state?: unknown
  durationMinutes?: SshLeaseDurationMinutes
  canary?: boolean
  canaryAlias?: string
  level?: BotGrantLevel | 'exec'
  projectMode?: BotHostProjectMode
  projectIndices?: number[]
  text?: string
  visibility?: PublishVisibility
  notes?: string
  handle?: string
  answers?: QuestionAnswer[]
  values?: FormValues
}

interface ParsedPreviewRequest {
  action: 'preview'
  anchor: string
  digest: string
  state: Record<string, unknown>
}

interface ParsedPromoteGenUiRequest {
  action: 'promoteGenUi'
  anchor: string
  digest: string
  state?: Record<string, unknown>
}

interface ParsedFileAccessOpRequest {
  action: 'fileAccessOp'
  anchor: string
  digest: string
  op: 'openSettings' | 'reopen'
}

interface ParsedBotLinkRequest {
  action: 'botLink'
  anchor: string
  digest: string
  target: string
}

interface ParsedCompleteProblemReportSaveRequest {
  action: 'completeProblemReportSave'
  anchor: string
  digest: string
  saveToken: string
}

interface ParsedCancelProblemReportSaveRequest {
  action: 'cancelProblemReportSave'
  anchor: string
  digest: string
  saveToken: string
}

interface PendingReportSave {
  token: string
  rowId: number
  sessionId: string
  anchor: string
  entryId: string
  digest: string
  expiresAt: number
}

interface DispatchOutcome {
  openArtifactId?: string
  reportOutcome?: 'sent' | 'saved' | 'save_required'
  reportId?: string
  saveToken?: string
  zipBase64?: string
  fallbackReason?: string
}

type ParsedReviewRequest =
  | ParsedDecideRequest
  | ParsedPreviewRequest
  | ParsedPromoteGenUiRequest
  | ParsedFileAccessOpRequest
  | ParsedBotLinkRequest
  | ParsedCompleteProblemReportSaveRequest
  | ParsedCancelProblemReportSaveRequest
  | ParsedHtmlReviewRequest
  | ParsedDecisionMediaRequest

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

function parseOptionId(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > MAX_OPTION_ID_CHARS || FORBIDDEN_ID_RE.test(trimmed)) {
    return undefined
  }
  return trimmed
}

function parseWorkAnswers(raw: unknown): QuestionAnswer[] {
  if (!Array.isArray(raw) || raw.length > MAX_WORK_ANSWERS) {
    throw new PreviewError('invalid_permission_answers')
  }
  const seenQuestions = new Set<number>()
  const out: QuestionAnswer[] = []
  for (const item of raw) {
    if (!isRecord(item)) throw new PreviewError('invalid_permission_answers')
    for (const k of Object.keys(item)) {
      if (k !== 'question' && k !== 'choices' && k !== 'text') {
        throw new PreviewError('unexpected_field')
      }
    }
    const q = item.question
    if (typeof q !== 'number' || !Number.isSafeInteger(q) || q < 0 || seenQuestions.has(q)) {
      throw new PreviewError('invalid_permission_answers')
    }
    seenQuestions.add(q)
    if (!Array.isArray(item.choices) || item.choices.length > MAX_WORK_ANSWERS) {
      throw new PreviewError('invalid_permission_answers')
    }
    const choices: number[] = []
    const seenChoices = new Set<number>()
    for (const c of item.choices) {
      if (typeof c !== 'number' || !Number.isSafeInteger(c) || c < 0) {
        throw new PreviewError('invalid_permission_answers')
      }
      if (!seenChoices.has(c)) {
        seenChoices.add(c)
        choices.push(c)
      }
    }
    let text: string | undefined
    if (item.text !== undefined) {
      if (typeof item.text !== 'string' || FORBIDDEN_TEXT_RE.test(item.text)) {
        throw new PreviewError('invalid_permission_answers')
      }
      if (item.text.length > MAX_WORK_ANSWER_CHARS) {
        throw new PreviewError('text_too_long')
      }
      text = item.text
    }
    out.push({ question: q, choices, ...(text !== undefined ? { text } : {}) })
  }
  return out
}

function parseWorkFormValues(raw: unknown): FormValues {
  if (!isRecord(raw)) throw new PreviewError('invalid_permission_form')
  const entries = Object.entries(raw)
  if (entries.length > MAX_WORK_FORM_FIELDS) {
    throw new PreviewError('invalid_permission_form')
  }
  const out: FormValues = {}
  for (const [key, value] of entries) {
    if (!key || key.length > 128 || FORBIDDEN_KEYS.has(key) || FORBIDDEN_ID_RE.test(key)) {
      throw new PreviewError('invalid_permission_form')
    }
    if (typeof value === 'string') {
      if (FORBIDDEN_TEXT_RE.test(value)) throw new PreviewError('invalid_permission_form')
      if (value.length > MAX_WORK_ANSWER_CHARS) throw new PreviewError('text_too_long')
      out[key] = value
    } else if (typeof value === 'boolean') {
      out[key] = value
    } else if (typeof value === 'number') {
      if (!Number.isFinite(value)) throw new PreviewError('invalid_permission_form')
      out[key] = value
    } else if (
      Array.isArray(value) &&
      value.length <= MAX_WORK_FORM_LIST &&
      value.every((v) => typeof v === 'string' && v.length <= 1_000 && !FORBIDDEN_TEXT_RE.test(v))
    ) {
      out[key] = [...value]
    } else {
      throw new PreviewError('invalid_permission_form')
    }
  }
  return out
}

function validateWorkFormAgainstSchema(
  fields: readonly FormField[],
  rawValues: FormValues,
): FormValues {
  const byKey = new Map(fields.map((f) => [f.key, f]))
  for (const key of Object.keys(rawValues)) {
    if (!byKey.has(key)) throw new PreviewError('invalid_permission_form')
  }
  const out: FormValues = {}
  for (const field of fields) {
    const val = rawValues[field.key]
    if (val === undefined) {
      if (field.required) throw new PreviewError('invalid_permission_form')
      continue
    }
    if (field.type === 'text') {
      if (typeof val !== 'string') throw new PreviewError('invalid_permission_form')
      if (field.required && val.trim().length === 0 && (field.minLength ?? 1) > 0) {
        throw new PreviewError('invalid_permission_form')
      }
      if (field.minLength !== undefined && val.length < field.minLength) {
        throw new PreviewError('invalid_permission_form')
      }
      if (field.maxLength !== undefined && val.length > field.maxLength) {
        throw new PreviewError('invalid_permission_form')
      }
      out[field.key] = val
    } else if (field.type === 'number') {
      if (typeof val !== 'number' || !Number.isFinite(val)) {
        throw new PreviewError('invalid_permission_form')
      }
      if (field.integer && !Number.isSafeInteger(val)) {
        throw new PreviewError('invalid_permission_form')
      }
      if (field.minimum !== undefined && val < field.minimum) {
        throw new PreviewError('invalid_permission_form')
      }
      if (field.maximum !== undefined && val > field.maximum) {
        throw new PreviewError('invalid_permission_form')
      }
      out[field.key] = val
    } else if (field.type === 'boolean') {
      if (typeof val !== 'boolean') throw new PreviewError('invalid_permission_form')
      out[field.key] = val
    } else if (field.type === 'choice') {
      if (typeof val !== 'string' || !field.choices.some((c) => c.value === val)) {
        throw new PreviewError('invalid_permission_form')
      }
      out[field.key] = val
    } else if (field.type === 'choices') {
      if (!Array.isArray(val)) throw new PreviewError('invalid_permission_form')
      const allowed = new Set(field.choices.map((c) => c.value))
      const uniq = Array.from(new Set(val))
      if (uniq.some((item) => !allowed.has(item))) {
        throw new PreviewError('invalid_permission_form')
      }
      if (field.required && uniq.length === 0) throw new PreviewError('invalid_permission_form')
      if (field.minItems !== undefined && uniq.length < field.minItems) {
        throw new PreviewError('invalid_permission_form')
      }
      if (field.maxItems !== undefined && uniq.length > field.maxItems) {
        throw new PreviewError('invalid_permission_form')
      }
      out[field.key] = uniq
    }
  }
  return out
}

function isSafeExternalUrl(raw: string): boolean {
  try {
    const parsed = new URL(raw.trim())
    return (
      (parsed.protocol === 'https:' || parsed.protocol === 'http:') &&
      !parsed.username &&
      !parsed.password &&
      Boolean(parsed.hostname)
    )
  } catch {
    return false
  }
}

function parseRequest(data: unknown): ParsedReviewRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const htmlReq = parseHtmlReviewRequest(data)
  if (htmlReq) return htmlReq
  const mediaReq = parseDecisionMediaRequest(data)
  if (mediaReq) return mediaReq
  if (data.action === 'completeProblemReportSave' || data.action === 'cancelProblemReportSave') {
    for (const key of Object.keys(data)) {
      if (!REPORT_SAVE_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    const saveToken = parseHex64(data.saveToken)
    return { action: data.action, anchor, digest, saveToken }
  }
  if (data.action === 'botLink') {
    for (const key of Object.keys(data)) {
      if (!BOT_LINK_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    if (typeof data.target !== 'string' || !BOT_LINK_TARGET_RE.test(data.target)) {
      throw new PreviewError('invalid_request')
    }
    return { action: 'botLink', anchor, digest, target: data.target }
  }
  if (data.action === 'fileAccessOp') {
    for (const key of Object.keys(data)) {
      if (!FILE_ACCESS_OP_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    if (data.op !== 'openSettings' && data.op !== 'reopen') {
      throw new PreviewError('invalid_request')
    }
    return { action: 'fileAccessOp', anchor, digest, op: data.op }
  }
  if (data.action === 'preview') {
    for (const key of Object.keys(data)) {
      if (!PREVIEW_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    if (!isRecord(data.state)) throw new PreviewError('invalid_request')
    return { action: 'preview', anchor, digest, state: data.state }
  }
  if (data.action === 'promoteGenUi') {
    for (const key of Object.keys(data)) {
      if (!PROMOTE_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    const anchor = parseHex64(data.anchor)
    const digest = parseHex64(data.digest)
    if (data.state !== undefined && !isRecord(data.state)) {
      throw new PreviewError('invalid_request')
    }
    return {
      action: 'promoteGenUi',
      anchor,
      digest,
      ...(data.state !== undefined ? { state: data.state } : {}),
    }
  }
  for (const key of Object.keys(data)) {
    if (!DECIDE_KEYS.has(key)) throw new PreviewError('unexpected_field')
  }
  if (data.action !== 'decide') throw new PreviewError('unsupported_op')
  const anchor = parseHex64(data.anchor)
  const digest = parseHex64(data.digest)
  const decision = parseDecision(data.decision)

  let optionId: string | undefined
  if (data.optionId !== undefined) {
    if (decision !== 'pick' && decision !== 'open') throw new PreviewError('unexpected_field')
    optionId = parseOptionId(data.optionId)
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

  let answers: QuestionAnswer[] | undefined
  if (data.answers !== undefined) {
    if (decision !== 'submit') throw new PreviewError('unexpected_field')
    answers = parseWorkAnswers(data.answers)
  }

  let values: FormValues | undefined
  if (data.values !== undefined) {
    if (decision !== 'submit') throw new PreviewError('unexpected_field')
    values = parseWorkFormValues(data.values)
  }

  const isWorkSubmit = answers !== undefined || values !== undefined
  if (answers !== undefined && values !== undefined) {
    throw new PreviewError('invalid_request')
  }

  let actionId: string | undefined
  if (data.actionId !== undefined) {
    if (decision !== 'submit' || isWorkSubmit) throw new PreviewError('unexpected_field')
    if (
      typeof data.actionId !== 'string' ||
      !GENUI_KEY_PATTERN.test(data.actionId) ||
      FORBIDDEN_KEYS.has(data.actionId)
    ) {
      throw new PreviewError('invalid_request')
    }
    actionId = data.actionId
  } else if (decision === 'submit' && !isWorkSubmit) {
    throw new PreviewError('invalid_request')
  }

  let state: unknown
  if (data.state !== undefined) {
    if ((decision !== 'save' && decision !== 'submit') || isWorkSubmit) {
      throw new PreviewError('unexpected_field')
    }
    if (!isRecord(data.state)) throw new PreviewError('invalid_request')
    state = data.state
  } else if (decision === 'save' || (decision === 'submit' && !isWorkSubmit)) {
    throw new PreviewError('invalid_request')
  }

  let durationMinutes: SshLeaseDurationMinutes | undefined
  if (data.durationMinutes !== undefined) {
    if (decision !== 'confirm' && decision !== 'use') throw new PreviewError('unexpected_field')
    if (data.durationMinutes !== 15 && data.durationMinutes !== 30 && data.durationMinutes !== 0) {
      throw new PreviewError('invalid_request')
    }
    durationMinutes = data.durationMinutes
  }

  let canary: boolean | undefined
  if (data.canary !== undefined) {
    if (decision !== 'confirm') throw new PreviewError('unexpected_field')
    if (typeof data.canary !== 'boolean') throw new PreviewError('invalid_request')
    canary = data.canary
  }

  let canaryAlias: string | undefined
  if (data.canaryAlias !== undefined) {
    if (decision !== 'confirm') throw new PreviewError('unexpected_field')
    if (
      typeof data.canaryAlias !== 'string' ||
      !data.canaryAlias.trim() ||
      data.canaryAlias.length > 80 ||
      FORBIDDEN_ID_RE.test(data.canaryAlias)
    ) {
      throw new PreviewError('invalid_request')
    }
    canaryAlias = data.canaryAlias.trim()
  }

  let level: BotGrantLevel | 'exec' | undefined
  if (data.level !== undefined) {
    if (decision !== 'use' && decision !== 'all' && decision !== 'confirm') {
      throw new PreviewError('unexpected_field')
    }
    if (
      data.level !== 'exec' &&
      !(BOT_GRANT_LEVELS as readonly string[]).includes(String(data.level))
    ) {
      throw new PreviewError('invalid_request')
    }
    level = data.level as BotGrantLevel | 'exec'
  }

  let projectMode: BotHostProjectMode | undefined
  if (data.projectMode !== undefined) {
    if (decision !== 'use' && decision !== 'all') throw new PreviewError('unexpected_field')
    if (data.projectMode !== 'all_projects' && data.projectMode !== 'selected_projects') {
      throw new PreviewError('invalid_request')
    }
    projectMode = data.projectMode
  }

  let projectIndices: number[] | undefined
  if (data.projectIndices !== undefined) {
    if (decision !== 'use' && decision !== 'all') throw new PreviewError('unexpected_field')
    if (
      !Array.isArray(data.projectIndices) ||
      data.projectIndices.length > MAX_BOT_PROJECT_INDICES
    ) {
      throw new PreviewError('invalid_request')
    }
    const seen = new Set<number>()
    const out: number[] = []
    for (const item of data.projectIndices) {
      if (typeof item !== 'number' || !Number.isSafeInteger(item) || item < 0) {
        throw new PreviewError('invalid_request')
      }
      if (!seen.has(item)) {
        seen.add(item)
        out.push(item)
      }
    }
    projectIndices = out
  }

  let text: string | undefined
  if (data.text !== undefined) {
    if (decision !== 'confirm') throw new PreviewError('unexpected_field')
    if (typeof data.text !== 'string' || FORBIDDEN_TEXT_RE.test(data.text)) {
      throw new PreviewError('invalid_request')
    }
    if (data.text.length > BOT_CHANNEL_REPLY_CHARS) {
      throw new PreviewError('text_too_long')
    }
    text = data.text
  }

  let visibility: PublishVisibility | undefined
  if (data.visibility !== undefined) {
    if (decision !== 'confirm') throw new PreviewError('unexpected_field')
    if (!PUBLISH_VISIBILITIES.includes(data.visibility as PublishVisibility)) {
      throw new PreviewError('invalid_request')
    }
    visibility = data.visibility as PublishVisibility
  }

  let notes: string | undefined
  if (data.notes !== undefined) {
    if (decision !== 'confirm') throw new PreviewError('unexpected_field')
    if (typeof data.notes !== 'string' || FORBIDDEN_TEXT_RE.test(data.notes)) {
      throw new PreviewError('invalid_request')
    }
    if (data.notes.length > LISTING_NOTES_CHARS) {
      throw new PreviewError('text_too_long')
    }
    notes = data.notes
  }

  let handle: string | undefined
  if (data.handle !== undefined) {
    if (decision !== 'confirm') throw new PreviewError('unexpected_field')
    if (typeof data.handle !== 'string') throw new PreviewError('invalid_request')
    const trimmed = data.handle.trim()
    if (trimmed.length > 0) {
      if (trimmed.length > 32 || !HANDLE.test(trimmed)) {
        throw new PreviewError('invalid_request')
      }
      handle = trimmed
    }
  }

  return {
    action: 'decide',
    anchor,
    decision,
    digest,
    ...(optionId !== undefined ? { optionId } : {}),
    ...(note !== undefined ? { note } : {}),
    ...(actionId !== undefined ? { actionId } : {}),
    ...(state !== undefined ? { state } : {}),
    ...(durationMinutes !== undefined ? { durationMinutes } : {}),
    ...(canary !== undefined ? { canary } : {}),
    ...(canaryAlias !== undefined ? { canaryAlias } : {}),
    ...(level !== undefined ? { level } : {}),
    ...(projectMode !== undefined ? { projectMode } : {}),
    ...(projectIndices !== undefined ? { projectIndices } : {}),
    ...(text !== undefined ? { text } : {}),
    ...(visibility !== undefined ? { visibility } : {}),
    ...(notes !== undefined ? { notes } : {}),
    ...(handle !== undefined ? { handle } : {}),
    ...(answers !== undefined ? { answers } : {}),
    ...(values !== undefined ? { values } : {}),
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
  private readonly enableComputerUse: ReviewServiceOptions['enableComputerUse']
  private readonly diagnostics: LiveDiagnostics | undefined
  private readonly reportAccess: (() => Promise<ReportAccess | null>) | undefined
  private readonly submitProblemReport: ReviewServiceOptions['submitProblemReport']
  private readonly openFileAccessSettings: ReviewServiceOptions['openFileAccessSettings']
  private readonly openExternalUrl: (url: string, signal: AbortSignal) => Promise<void>
  private readonly readSessionBlob: SessionBlobReader | undefined
  private readonly platform: NodeJS.Platform
  private readonly remoteWorkspace: boolean
  private readonly shutdown = new AbortController()
  private readonly pendingReportSaves = new Map<string, PendingReportSave>()
  private closed = false

  constructor(context: ServiceContext, options?: ReviewServiceOptions) {
    this.context = context as ReviewServiceContext
    this.computer = options?.computer
    this.enableComputerUse = options?.enableComputerUse
    this.diagnostics = options?.diagnostics
    this.reportAccess = options?.reportAccess
    this.submitProblemReport = options?.submitProblemReport
    this.openFileAccessSettings = options?.openFileAccessSettings
    this.openExternalUrl = options?.openExternalUrl ?? openSystemBrowser
    this.readSessionBlob = options?.readSessionBlob
    this.platform = options?.platform ?? process.platform
    this.remoteWorkspace = options?.remoteWorkspace === true
    this.htmlManager = new LiveReviewHtmlManager({
      ...options?.htmlWindow,
      allowLocalHtmlWindow: options?.allowLocalHtmlWindow === true,
    })
  }

  async close(): Promise<void> {
    this.closed = true
    this.shutdown.abort()
    this.pendingReportSaves.clear()
    this.htmlManager.close()
  }

  private pruneReportSaves(): void {
    const now = Date.now()
    for (const [key, item] of this.pendingReportSaves.entries()) {
      if (item.expiresAt <= now) this.pendingReportSaves.delete(key)
    }
  }

  private allocateReportSaveToken(
    rowId: number,
    sessionId: string,
    anchor: string,
    entryId: string,
    digest: string,
  ): string {
    this.pruneReportSaves()
    for (const [key, item] of this.pendingReportSaves.entries()) {
      if (item.rowId === rowId && item.sessionId === sessionId && item.entryId === entryId) {
        this.pendingReportSaves.delete(key)
      }
    }
    if (this.pendingReportSaves.size >= MAX_REPORT_SAVE_TOKENS) {
      const oldest = this.pendingReportSaves.keys().next().value
      if (oldest) this.pendingReportSaves.delete(oldest)
    }
    const token = randomBytes(32).toString('hex')
    this.pendingReportSaves.set(token, {
      token,
      rowId,
      sessionId,
      anchor,
      entryId,
      digest,
      expiresAt: Date.now() + REPORT_SAVE_TTL_MS,
    })
    return token
  }

  async handle(
    id: number,
    _token: number,
    data: unknown,
  ): Promise<
    | WireReviewResult
    | WireProblemReportCancelResult
    | WireGenUiPreviewResult
    | WireGenUiHtmlOpenResult
    | WireGenUiHtmlAnswerResult
    | WireGenUiHtmlCancelResult
    | WireDecisionMediaResult
    | WireDecisionHtmlResult
    | WireFileAccessOpResult
    | WireBotLinkResult
  > {
    if (this.closed) throw new PreviewError('request_failed')
    const req = parseRequest(data)

    if (typeof this.context.reviewEntry !== 'function') {
      throw new PreviewError('operation_restricted')
    }

    if (req.action === 'cancelHtml') {
      return this.htmlManager.cancel({ rowId: id, req })
    }

    if (req.action === 'cancelProblemReportSave') {
      this.pruneReportSaves()
      const saved = this.pendingReportSaves.get(req.saveToken)
      if (saved) {
        if (saved.rowId !== id || saved.anchor !== req.anchor || saved.digest !== req.digest) {
          throw new PreviewError('conflict')
        }
        this.pendingReportSaves.delete(req.saveToken)
      }
      return { ok: true, cancelled: true, anchor: req.anchor, digest: req.digest }
    }

    if (req.action === 'openHtml' || req.action === 'answerHtml') {
      if (!this.htmlManager.isAllowed()) {
        throw new PreviewError('operation_restricted')
      }
    }

    const sessionId = this.context.session(id)
    const entry = this.context.reviewEntry(id, req.anchor)
    if (!entry) throw new PreviewError('not_found')

    const entryId = parseEntryId(entry.id)
    if (!entryId) throw new PreviewError('invalid_entry')

    const scope: ComputerReviewScope | undefined =
      entry.kind === 'computer_app'
        ? this.computer
          ? { sessionId, generation: this.computer.generation(sessionId) }
          : undefined
        : entry.kind === 'genui' ||
            entry.kind === 'computer_setup' ||
            entry.kind === 'problem_report' ||
            entry.kind === 'file_access' ||
            entry.kind === 'bot_work_request'
          ? {
              sessionId,
              generation: this.computer?.generation(sessionId),
              canEnableComputerUse: typeof this.enableComputerUse === 'function',
              canSubmitProblemReport:
                !this.remoteWorkspace &&
                (this.diagnostics !== undefined || typeof this.submitProblemReport === 'function'),
              canOpenFileAccessSettings: typeof this.openFileAccessSettings === 'function',
              canOpenExternalUrl: !this.remoteWorkspace,
              allowLocalHtmlWindow: this.htmlManager.isAllowed(),
              platform: this.platform,
            }
          : undefined
    const projected = projectReviewEntry(entry, scope)
    if (!projected) throw new PreviewError('not_found')

    if (projected.review.digest !== req.digest) {
      throw new PreviewError('conflict')
    }

    if (req.action === 'completeProblemReportSave') {
      if (entry.kind !== 'problem_report' || entry.outcome !== null) {
        throw new PreviewError('operation_restricted')
      }
      this.pruneReportSaves()
      const record = this.pendingReportSaves.get(req.saveToken)
      if (
        !record ||
        record.rowId !== id ||
        record.sessionId !== sessionId ||
        record.anchor !== req.anchor ||
        record.entryId !== entryId ||
        record.digest !== req.digest
      ) {
        throw new PreviewError('conflict')
      }
      // Consume synchronously before host RPC so every save token is strictly one-time use.
      this.pendingReportSaves.delete(req.saveToken)
      try {
        await this.context.port.request('sessions.answerReport', {
          sessionId,
          entryId,
          outcome: { kind: 'saved' },
        })
        return {
          ok: true,
          anchor: req.anchor,
          decision: 'confirm',
          digest: req.digest,
          reportOutcome: 'saved',
        }
      } catch (error: unknown) {
        throw classifyHostError(error)
      }
    }

    if (req.action === 'loadDecisionMedia' || req.action === 'openDecisionHtml') {
      if (entry.kind !== 'decision') throw new PreviewError('operation_restricted')
      const readBlob: SessionBlobReader =
        this.readSessionBlob ??
        ((sid, hash) => this.context.port.request('sessions.blob', { sessionId: sid, hash }))
      try {
        if (req.action === 'loadDecisionMedia') {
          return await loadDecisionMedia({ sessionId, entry, req, readBlob })
        }
        return await openDecisionHtml({
          sessionId,
          entry,
          req,
          allowLocalHtmlWindow: this.htmlManager.isAllowed(),
          readBlob,
        })
      } catch (error: unknown) {
        throw classifyHostError(error)
      }
    }

    if (req.action === 'botLink') {
      try {
        return await this.resolveBotLink(
          entry,
          sessionId,
          entryId,
          req.anchor,
          req.digest,
          req.target,
        )
      } catch (error: unknown) {
        throw classifyHostError(error)
      }
    }

    if (req.action === 'fileAccessOp') {
      if (entry.kind !== 'file_access') throw new PreviewError('operation_restricted')
      const pending =
        entry.source === 'tool'
          ? entry.outcome === null
          : entry.outcome === null && !entry.dismissed
      if (!pending) throw new PreviewError('operation_restricted')
      if (this.platform !== 'darwin') {
        throw new PreviewError('unsupported_op')
      }
      if (req.op === 'openSettings') {
        if (typeof this.openFileAccessSettings !== 'function') {
          throw new PreviewError('unsupported_op')
        }
        try {
          await this.openFileAccessSettings()
          return {
            ok: true,
            fileAccessOp: 'openSettings',
            anchor: req.anchor,
            digest: req.digest,
          }
        } catch (error: unknown) {
          throw classifyHostError(error)
        }
      }
      try {
        const res = (await this.context.port.request('fileAccess.reopen', {
          sessionId,
          entryId,
        })) as { ok?: boolean } | undefined
        if (!res?.ok) throw new PreviewError('operation_restricted')
        return {
          ok: true,
          fileAccessOp: 'reopen',
          anchor: req.anchor,
          digest: req.digest,
        }
      } catch (error: unknown) {
        throw classifyHostError(error)
      }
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

    if (req.action === 'promoteGenUi') {
      if (entry.kind !== 'genui' || entry.status === 'error') {
        throw new PreviewError('operation_restricted')
      }
      const existingArtifactId =
        typeof entry.artifactId === 'string' && ARTIFACT_ID.test(entry.artifactId)
          ? entry.artifactId
          : undefined
      if (!existingArtifactId && (entry.mode !== 'html' || !validateGenUiHtml(entry.html).ok)) {
        throw new PreviewError('operation_restricted')
      }
      let nextState: GenUiState | undefined
      if (req.state !== undefined) {
        const checked = validateGenUiState(req.state)
        if (!checked.ok) throw new PreviewError('invalid_request')
        nextState = checked.value
      }
      try {
        const promoted = (await this.context.port.request('genui.promote', {
          sessionId,
          entryId,
          ...(nextState !== undefined ? { state: nextState } : {}),
        })) as { artifactId?: unknown } | undefined
        if (typeof promoted?.artifactId !== 'string' || !ARTIFACT_ID.test(promoted.artifactId)) {
          throw new PreviewError('request_failed')
        }
        return {
          ok: true,
          anchor: req.anchor,
          decision: 'open',
          digest: req.digest,
          openArtifactId: promoted.artifactId,
        }
      } catch (error: unknown) {
        throw classifyHostError(error)
      }
    }

    const decisionOptionOpen =
      entry.kind === 'decision' &&
      req.decision === 'open' &&
      req.optionId !== undefined &&
      projected.review.options?.some(
        (opt) => opt.id === req.optionId && opt.canOpenArtifact === true,
      )
    const allowedAction =
      decisionOptionOpen || projected.review.actions.some((action) => action.id === req.decision)
    if (!allowedAction) {
      throw new PreviewError('operation_restricted')
    }

    if (entry.kind === 'computer_app' && req.decision !== 'decline') {
      if (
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
      const outcome = await this.dispatch(id, sessionId, entryId, entry, projected.review, req)
      return {
        ok: true,
        anchor: req.anchor,
        decision: req.decision,
        digest: req.digest,
        ...(outcome?.openArtifactId !== undefined
          ? { openArtifactId: outcome.openArtifactId }
          : {}),
        ...(outcome?.reportOutcome !== undefined ? { reportOutcome: outcome.reportOutcome } : {}),
        ...(outcome?.reportId !== undefined ? { reportId: outcome.reportId } : {}),
        ...(outcome?.saveToken !== undefined ? { saveToken: outcome.saveToken } : {}),
        ...(outcome?.zipBase64 !== undefined ? { zipBase64: outcome.zipBase64 } : {}),
        ...(outcome?.fallbackReason !== undefined
          ? { fallbackReason: outcome.fallbackReason }
          : {}),
      }
    } catch (error: unknown) {
      throw classifyHostError(error)
    }
  }

  private async dispatch(
    rowId: number,
    sessionId: string,
    entryId: string,
    entry: ThreadEntry,
    projected: WireReview,
    req: ParsedDecideRequest,
  ): Promise<DispatchOutcome | undefined> {
    const { decision } = req
    switch (entry.kind) {
      case 'genui': {
        if (
          decision === 'open' &&
          req.optionId === undefined &&
          typeof entry.artifactId === 'string' &&
          ARTIFACT_ID.test(entry.artifactId)
        ) {
          const versions = await this.context.port.request('artifacts.versions', {
            id: entry.artifactId,
          })
          if (!Array.isArray(versions) || versions.length === 0) {
            throw new PreviewError('not_found')
          }
          return { openArtifactId: entry.artifactId }
        }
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
        if (decision === 'open') {
          if (!req.optionId) throw new PreviewError('invalid_request')
          const opt = entry.options.find((item) => item.id === req.optionId)
          const artifactId = opt?.preview?.kind === 'artifact' ? opt.preview.artifactId : undefined
          if (!artifactId || !ARTIFACT_ID.test(artifactId)) {
            throw new PreviewError('operation_restricted')
          }
          const versions = await this.context.port.request('artifacts.versions', {
            id: artifactId,
          })
          if (!Array.isArray(versions) || versions.length === 0) {
            throw new PreviewError('not_found')
          }
          return { openArtifactId: artifactId }
        }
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
        if (entry.outcome === null && (decision === 'confirm' || decision === 'skip')) {
          await this.context.port.request('control.answerAsk', {
            sessionId,
            entryId,
            outcome: decision === 'confirm' ? 'done' : 'skipped',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'surface_access':
        if (
          entry.decision === null &&
          (decision === 'use' || decision === 'confirm' || decision === 'decline')
        ) {
          await this.context.port.request('surfaces.answerAccess', {
            sessionId,
            entryId,
            decision: decision === 'decline' ? 'deny' : 'allow',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'device_access':
        if (
          entry.decision === null &&
          (decision === 'use' || decision === 'all' || decision === 'decline')
        ) {
          await this.context.port.request('devices.answerAccess', {
            sessionId,
            entryId,
            decision: decision === 'decline' ? 'deny' : decision === 'use' ? 'session' : 'always',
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
        if (entry.outcome === null && decision === 'confirm') {
          const doneSet = new Set(entry.done)
          const remaining = entry.steps.filter((s) => !doneSet.has(s))
          if (
            typeof this.enableComputerUse !== 'function' ||
            remaining.length !== 1 ||
            remaining[0] !== 'enable'
          ) {
            throw new PreviewError('operation_restricted')
          }
          await this.enableComputerUse()
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'browser_origin':
        if (
          entry.decision === null &&
          (decision === 'use' || decision === 'all' || decision === 'decline')
        ) {
          await this.context.port.request('browser.answerOrigin', {
            sessionId,
            entryId,
            decision: decision === 'decline' ? 'deny' : decision === 'use' ? 'session' : 'project',
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')

      case 'file_access': {
        const pending =
          entry.source === 'tool'
            ? entry.outcome === null
            : entry.outcome === null && !entry.dismissed
        if (!pending) throw new PreviewError('operation_restricted')
        if (decision === 'decline') {
          if (entry.source === 'tool') {
            await this.context.port.request('fileAccess.decline', { sessionId, entryId })
          } else {
            await this.context.port.request('fileAccess.dismissFallback', { sessionId, entryId })
          }
          return undefined
        }
        if (decision === 'use') {
          if (entry.access !== 'read' || entry.hasDirectory || entry.paths.length === 0) {
            throw new PreviewError('operation_restricted')
          }
          const picked = (await this.context.port.request('fileAccess.pickFile', {
            sessionId,
            entryId,
            path: entry.paths[0],
          })) as { cancelled?: boolean } | undefined
          if (picked?.cancelled) {
            throw new PreviewError('permission_failed')
          }
          return undefined
        }
        if (decision === 'confirm') {
          const probed = (await this.context.port.request('fileAccess.probe', {
            sessionId,
            entryId,
          })) as { granted?: boolean } | undefined
          if (!probed?.granted) {
            throw new PreviewError('permission_failed')
          }
          if (entry.source === 'fallback') {
            await this.context.port.request('fileAccess.completeFallback', {
              sessionId,
              entryId,
            })
          }
          return undefined
        }
        throw new PreviewError('operation_restricted')
      }

      case 'problem_report':
        if (entry.outcome === null && decision === 'skip') {
          await this.context.port.request('sessions.answerReport', {
            sessionId,
            entryId,
            outcome: { kind: 'skipped' },
          })
          return undefined
        }
        if (entry.outcome === null && decision === 'confirm') {
          if (this.remoteWorkspace) {
            throw new PreviewError('operation_restricted')
          }
          if (typeof this.submitProblemReport === 'function') {
            await this.submitProblemReport({ sessionId, entryId })
            return undefined
          }
          if (!this.diagnostics) {
            throw new PreviewError('operation_restricted')
          }
          const description = `${entry.title}\n\n${entry.details}`
          const packaged = await this.diagnostics.submitOrPackageProblemReport({
            description,
            sessionId,
            error: entry.error,
            reportAccess: this.reportAccess,
          })
          if (packaged.kind === 'sent') {
            await this.context.port.request('sessions.answerReport', {
              sessionId,
              entryId,
              outcome: { kind: 'sent', reportId: packaged.reportId },
            })
            return { reportOutcome: 'sent', reportId: packaged.reportId }
          }
          if (packaged.kind === 'save_required') {
            const saveToken = this.allocateReportSaveToken(
              rowId,
              sessionId,
              req.anchor,
              entryId,
              req.digest,
            )
            return {
              reportOutcome: 'save_required',
              saveToken,
              zipBase64: packaged.zipBase64,
              ...(packaged.fallbackReason ? { fallbackReason: packaged.fallbackReason } : {}),
            }
          }
          throw new PreviewError('request_failed')
        }
        throw new PreviewError('operation_restricted')

      case 'ssh_access':
        if (entry.outcome === null) {
          if (decision === 'decline') {
            await this.context.port.request('sessions.answerSshAccess', {
              sessionId,
              entryId,
              decision: 'deny',
            })
            return undefined
          }
          if (decision === 'confirm') {
            await this.context.port.request('sessions.answerSshAccess', {
              sessionId,
              entryId,
              decision: 'allow',
              durationMinutes: req.durationMinutes ?? entry.defaultDurationMinutes,
            })
            return undefined
          }
          if (decision === 'use' && entry.requestedLevel === 'exec') {
            await this.context.port.request('sessions.answerSshAccess', {
              sessionId,
              entryId,
              decision: 'allow_readonly',
              durationMinutes: req.durationMinutes ?? entry.defaultDurationMinutes,
            })
            return undefined
          }
        }
        throw new PreviewError('operation_restricted')

      case 'ssh_exec':
        if (entry.outcome === null && entry.phase === 'pending_exec') {
          if (decision === 'decline') {
            await this.context.port.request('sessions.answerSshExec', {
              sessionId,
              entryId,
              decision: 'deny',
            })
            return undefined
          }
          if (decision === 'confirm') {
            const canCanary = entry.targets.length >= 2
            const canary = canCanary ? (req.canary ?? entry.defaultCanary) : undefined
            let canaryAlias: string | undefined
            if (canCanary && canary) {
              const targetAliases = new Set(entry.targets.map((t) => t.alias))
              const chosen = req.canaryAlias ?? (entry.canaryTargetAlias || entry.targets[0]?.alias)
              if (!chosen || !targetAliases.has(chosen)) {
                throw new PreviewError('invalid_request')
              }
              canaryAlias = chosen
            }
            await this.context.port.request('sessions.answerSshExec', {
              sessionId,
              entryId,
              decision: 'run',
              ...(canary !== undefined ? { canary } : {}),
              ...(canaryAlias !== undefined ? { canaryAlias } : {}),
            })
            return undefined
          }
        }
        if (entry.outcome === null && entry.phase === 'pending_rollout') {
          if (decision === 'stop' || decision === 'confirm') {
            await this.context.port.request('sessions.answerSshRollout', {
              sessionId,
              entryId,
              decision: decision === 'stop' ? 'stop' : 'continue',
            })
            return undefined
          }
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

      case 'bot_target_access': {
        if (entry.outcome !== null) throw new PreviewError('operation_restricted')
        if (decision === 'decline') {
          await this.context.port.request('sessions.answerBotTargetAccess', {
            sessionId,
            entryId,
            decision: 'decline',
          })
          return undefined
        }
        if (entry.handoff) {
          if (decision !== 'use') throw new PreviewError('operation_restricted')
          await this.context.port.request('sessions.answerBotTargetAccess', {
            sessionId,
            entryId,
            decision: 'allow_once',
            projectMode: 'all_projects',
            projectPaths: [],
          })
          return undefined
        }
        if (entry.registerProjectOnly) {
          if (decision !== 'all' || !entry.requestedProjectPath) {
            throw new PreviewError('operation_restricted')
          }
          await this.context.port.request('sessions.answerBotTargetAccess', {
            sessionId,
            entryId,
            decision: 'allow_permanent',
            projectMode: 'selected_projects',
            projectPaths: [entry.requestedProjectPath],
            level: entry.level ?? 'read',
            registerProject: true,
          })
          return undefined
        }
        if (entry.unregisterProjectOnly) {
          if (decision !== 'all') throw new PreviewError('operation_restricted')
          let projectPaths: string[]
          if (entry.requestedProjectPath) {
            projectPaths = [entry.requestedProjectPath]
          } else {
            const indices = req.projectIndices ?? entry.availableProjects.map((_, i) => i)
            projectPaths = []
            for (const idx of indices) {
              const proj = entry.availableProjects[idx]
              if (!proj) throw new PreviewError('invalid_request')
              projectPaths.push(proj.path)
            }
          }
          if (projectPaths.length === 0) throw new PreviewError('invalid_request')
          await this.context.port.request('sessions.answerBotTargetAccess', {
            sessionId,
            entryId,
            decision: 'allow_permanent',
            projectMode: 'selected_projects',
            projectPaths,
            unregisterProject: true,
          })
          return undefined
        }
        if (decision !== 'use' && decision !== 'all' && decision !== 'confirm') {
          throw new PreviewError('operation_restricted')
        }
        const promoteFolder =
          decision === 'confirm' &&
          entry.requestedFolder === true &&
          entry.hostId === null &&
          Boolean(entry.requestedProjectPath)
        if (decision === 'confirm' && !promoteFolder) {
          throw new PreviewError('operation_restricted')
        }
        const askedLevel: BotGrantLevel = entry.level ?? 'read'
        let level: BotGrantLevel = askedLevel
        if (req.level !== undefined) {
          if (req.level === 'exec') throw new PreviewError('invalid_request')
          const askedRank = BOT_GRANT_LEVELS.indexOf(askedLevel)
          const chosenRank = BOT_GRANT_LEVELS.indexOf(req.level)
          if (chosenRank < 0 || chosenRank > askedRank) {
            throw new PreviewError('operation_restricted')
          }
          level = req.level
        }
        let projectMode: BotHostProjectMode
        let projectPaths: string[]
        if (entry.requestedProjectPath) {
          projectMode = 'selected_projects'
          projectPaths = [entry.requestedProjectPath]
        } else if (req.projectMode === 'all_projects') {
          projectMode = 'all_projects'
          projectPaths = []
        } else {
          projectMode = 'selected_projects'
          const indices = req.projectIndices ?? []
          projectPaths = []
          for (const idx of indices) {
            const proj = entry.availableProjects[idx]
            if (!proj) throw new PreviewError('invalid_request')
            projectPaths.push(proj.path)
          }
          if (projectPaths.length === 0) throw new PreviewError('invalid_request')
        }
        await this.context.port.request('sessions.answerBotTargetAccess', {
          sessionId,
          entryId,
          decision: decision === 'use' ? 'allow_once' : 'allow_permanent',
          projectMode,
          projectPaths,
          level,
          ...(promoteFolder ? { registerProject: true } : {}),
        })
        return undefined
      }

      case 'bot_ssh_access':
        if (entry.outcome === null) {
          if (decision === 'decline') {
            await this.context.port.request('sessions.answerBotSshAccess', {
              sessionId,
              entryId,
              decision: 'decline',
            })
            return undefined
          }
          if (decision === 'use' || decision === 'all') {
            let level: 'read' | 'exec' = entry.level
            if (req.level !== undefined) {
              if (req.level !== 'read' && req.level !== 'exec') {
                throw new PreviewError('invalid_request')
              }
              if (req.level === 'exec' && entry.level === 'read') {
                throw new PreviewError('operation_restricted')
              }
              level = req.level
            }
            await this.context.port.request('sessions.answerBotSshAccess', {
              sessionId,
              entryId,
              decision: decision === 'use' ? 'allow_once' : 'allow_permanent',
              level,
            })
            return undefined
          }
        }
        throw new PreviewError('operation_restricted')

      case 'bot_channel_reply':
        if (entry.state === 'waiting') {
          if (decision === 'keep') {
            await this.context.port.request('bots.channelReplyAnswer', {
              botId: entry.botId,
              replyId: entry.replyId,
              action: 'keep',
            })
            return undefined
          }
          if (decision === 'confirm') {
            let textOverride: string | undefined
            if (req.text !== undefined) {
              const trimmed = req.text.trim()
              if (!trimmed) throw new PreviewError('empty_text')
              if (trimmed !== entry.body.trim()) textOverride = trimmed
            }
            await this.context.port.request('bots.channelReplyAnswer', {
              botId: entry.botId,
              replyId: entry.replyId,
              action: 'send',
              ...(textOverride !== undefined ? { text: textOverride } : {}),
            })
            return undefined
          }
        }
        throw new PreviewError('operation_restricted')

      case 'bot_delivery': {
        const delivery = entry.delivery
        const settled = delivery.choice === 'discard' || delivery.cleanedAt !== undefined
        const merged = botDeliveryMerged(delivery)
        const passed = delivery.passedAt !== undefined && !settled && !merged
        if (delivery.empty === true || settled || passed) {
          throw new PreviewError('operation_restricted')
        }
        const waits = botDeliveryWaits(delivery)
        const mergeStep = delivery.steps.find((step) => step.kind === 'merge')
        const canHold = mergeStep !== undefined && mergeStep.state !== 'done'
        let action: BotDeliveryAction | null = null
        if (waits) {
          if (decision === 'confirm') action = 'merge'
          else if (decision === 'use') action = 'push_pr'
          else if (decision === 'decline') action = 'discard'
        } else if (canHold) {
          if (delivery.held && decision === 'confirm') action = 'continue'
          else if (!delivery.held && decision === 'stop') action = 'hold'
        }
        if (!action) throw new PreviewError('operation_restricted')
        await this.context.port.request('bots.deliveryAction', {
          requestId: entry.requestId,
          action,
        })
        return undefined
      }

      case 'bot_dispatch': {
        if (
          decision === 'confirm' &&
          (entry.status === 'waiting_host' ||
            entry.status === 'failed' ||
            entry.status === 'approval_timeout')
        ) {
          await this.context.port.request('bots.retryPending', {
            requestId: entry.requestId,
          })
          return undefined
        }
        if (
          decision === 'stop' &&
          (entry.status === 'waiting_host' ||
            entry.status === 'approval_timeout' ||
            entry.status === 'queued' ||
            entry.status === 'running' ||
            entry.status === 'waiting_user')
        ) {
          await this.context.port.request('bots.cancelRequest', {
            requestId: entry.requestId,
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')
      }

      case 'bot_work_request': {
        const perm = entry.permission
        if (!perm) throw new PreviewError('operation_restricted')
        if (decision === 'decline') {
          const rejectOpt = perm.options.find(
            (o) => o.kind === 'reject_once' || o.kind === 'reject_always',
          )
          if (!rejectOpt) throw new PreviewError('permission_option_missing')
          await this.context.port.request('permissions.respond', {
            sessionId,
            requestId: perm.requestId,
            optionId: rejectOpt.id,
          })
          return undefined
        }
        if (decision === 'submit' && req.answers !== undefined) {
          const questions = perm.questions
          if (!questions || questions.length === 0) {
            throw new PreviewError('operation_restricted')
          }
          for (const ans of req.answers) {
            const q = questions[ans.question]
            if (!q) throw new PreviewError('invalid_permission_answers')
            if (!q.multiSelect && ans.choices.length > 1) {
              throw new PreviewError('invalid_permission_answers')
            }
            if (ans.choices.some((idx) => idx < 0 || idx >= q.options.length)) {
              throw new PreviewError('invalid_permission_answers')
            }
            if (ans.text !== undefined && !q.allowsText) {
              throw new PreviewError('invalid_permission_answers')
            }
          }
          await this.context.port.request('permissions.respond', {
            sessionId,
            requestId: perm.requestId,
            answers: req.answers,
          })
          return undefined
        }
        if (decision === 'submit' && req.values !== undefined) {
          if (perm.elicitation?.kind !== 'form') {
            throw new PreviewError('operation_restricted')
          }
          const validated = validateWorkFormAgainstSchema(perm.elicitation.fields, req.values)
          await this.context.port.request('permissions.respond', {
            sessionId,
            requestId: perm.requestId,
            values: validated,
          })
          return undefined
        }
        if (decision === 'use') {
          if (perm.elicitation?.kind !== 'url' || this.remoteWorkspace) {
            throw new PreviewError('operation_restricted')
          }
          const rawUrl = perm.elicitation.url
          if (!isSafeExternalUrl(rawUrl)) {
            throw new PreviewError('operation_restricted')
          }
          const allowOpt = perm.options.find((o) => o.kind === 'allow_once')
          if (!allowOpt) throw new PreviewError('permission_option_missing')
          await this.context.port.request('permissions.respond', {
            sessionId,
            requestId: perm.requestId,
            optionId: allowOpt.id,
          })
          try {
            await this.openExternalUrl(rawUrl, this.shutdown.signal)
          } catch {
            throw new PreviewError('permission_browser_failed')
          }
          return undefined
        }
        if (decision === 'pick') {
          if ((perm.questions && perm.questions.length > 0) || perm.elicitation) {
            throw new PreviewError('operation_restricted')
          }
          if (!req.optionId) throw new PreviewError('invalid_request')
          const opt = perm.options.find((o) => o.id === req.optionId)
          if (!opt) throw new PreviewError('invalid_permission_option')
          if (perm.risk === 'destructive' && opt.kind === 'allow_always') {
            throw new PreviewError('operation_restricted')
          }
          if (req.note !== undefined && !opt.note) {
            throw new PreviewError('invalid_permission_note')
          }
          await this.context.port.request('permissions.respond', {
            sessionId,
            requestId: perm.requestId,
            optionId: opt.id,
            ...(opt.note && req.note ? { note: req.note } : {}),
          })
          return undefined
        }
        throw new PreviewError('operation_restricted')
      }

      case 'market_publish':
        if (entry.outcome === null) {
          if (decision === 'decline') {
            await this.context.port.request('market.answerPublish', {
              sessionId,
              entryId,
              decision: 'later',
            })
            return undefined
          }
          if (decision === 'confirm') {
            if (
              req.visibility !== undefined &&
              (entry.action !== 'publish' || entry.listingId !== null)
            ) {
              throw new PreviewError('unexpected_field')
            }
            await this.context.port.request('market.answerPublish', {
              sessionId,
              entryId,
              decision: 'confirm',
              ...(req.visibility !== undefined ? { visibility: req.visibility } : {}),
              ...(req.notes !== undefined ? { notes: req.notes } : {}),
              ...(req.handle !== undefined ? { handle: req.handle } : {}),
            })
            return undefined
          }
        }
        throw new PreviewError('operation_restricted')

      case 'artifact':
        if (
          decision === 'open' &&
          req.optionId === undefined &&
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
          return { openArtifactId: entry.artifactId }
        }
        throw new PreviewError('operation_restricted')

      default:
        throw new PreviewError('operation_restricted')
    }
  }

  private async resolveBotLink(
    entry: ThreadEntry,
    sessionId: string,
    entryId: string,
    anchor: string,
    digest: string,
    target: string,
  ): Promise<WireBotLinkResult> {
    if (entry.kind === 'memory' && target === 'open_memory') {
      const exists =
        entry.action === 'forget'
          ? entry.status === 'undone'
          : entry.status === 'written' || entry.status === 'accepted'
      if (!exists) throw new PreviewError('operation_restricted')
      const rawMemoryId =
        typeof entry.memoryId === 'string' &&
        entry.memoryId.trim().length > 0 &&
        !FORBIDDEN_ID_RE.test(entry.memoryId)
          ? entry.memoryId.trim()
          : null
      if (entry.layer === 'global') {
        if (!rawMemoryId) throw new PreviewError('not_found')
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          openMemory: { layer: 'global', entryId: rawMemoryId },
        }
      }
      const summary =
        (await this.context.port.request('sessions.summary', { sessionId }).catch(() => null))
          ?.summary ?? null
      if (entry.layer === 'project') {
        if (!rawMemoryId) throw new PreviewError('not_found')
        const rawProject = summary?.projectPath
        if (typeof rawProject !== 'string' || !rawProject || FORBIDDEN_ID_RE.test(rawProject)) {
          throw new PreviewError('not_found')
        }
        const project = this.context.project(rawProject)
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          openMemory: { layer: 'project', project, entryId: rawMemoryId },
        }
      }
      if (entry.layer === 'bot') {
        const botId = summary?.bot?.botId
        if (typeof botId !== 'string' || !botId || FORBIDDEN_ID_RE.test(botId)) {
          throw new PreviewError('not_found')
        }
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          openMemory: {
            layer: 'bot',
            botId,
            ...(rawMemoryId ? { entryId: rawMemoryId } : {}),
          },
        }
      }
      throw new PreviewError('operation_restricted')
    }
    if (entry.kind === 'bot_change' && target === 'edit_create') {
      if (entry.action !== 'create' || entry.outcome !== null) {
        throw new PreviewError('operation_restricted')
      }
      const rawAvatar = entry.bot.avatar
      const avatar: WireBotCreatePrefill['avatar'] =
        rawAvatar?.kind === 'monogram'
          ? { kind: 'monogram', text: rawAvatar.text, palette: rawAvatar.palette }
          : rawAvatar?.kind === 'preset'
            ? { kind: 'preset', preset: rawAvatar.preset, palette: rawAvatar.palette }
            : { kind: 'preset', preset: 'fox', palette: 'fox' }
      const editBotCreate: WireBotCreatePrefill = {
        sessionId,
        entryId,
        name: entry.bot.name,
        handle: entry.bot.handle,
        description: entry.bot.description ?? '',
        avatar,
        agentId: entry.bot.agentId,
        model: entry.bot.model ?? null,
        effort: entry.bot.effort ?? null,
        roleMarkdown: entry.bot.roleMarkdown ?? '',
        grants: Array.isArray(entry.bot.grants) ? entry.bot.grants : [],
        limits: entry.bot.limits ?? { ...DEFAULT_BOT_LIMITS },
        showWorkInProjects: entry.bot.showWorkInProjects === true,
        ...(entry.proposer?.createdBy ? { createdBy: entry.proposer.createdBy } : {}),
      }
      return { ok: true, botLink: true, anchor, digest, editBotCreate }
    }
    if (entry.kind === 'user') {
      const handoff = sessionReportFrom(entry)?.handoff ?? entry.from?.handoff
      if (!handoff) throw new PreviewError('operation_restricted')
      if (target === 'open_bot') {
        return { ok: true, botLink: true, anchor, digest, openBotId: handoff.botId }
      }
      if (target.startsWith('handoff_file:')) {
        const idx = Number(target.slice('handoff_file:'.length))
        const file = Array.isArray(handoff.files) ? handoff.files[idx] : undefined
        if (!file) throw new PreviewError('not_found')
        const safeSpacePath = file.path.replace(/\\/g, '/').replace(/^\/+|\/+$/g, '')
        if (
          !safeSpacePath ||
          safeSpacePath.split('/').some((seg) => !seg || seg === '.' || seg === '..')
        ) {
          throw new PreviewError('invalid_request')
        }
        if (!this.remoteWorkspace) {
          const res = (await this.context.port.request('bots.workspaceReveal', {
            botId: handoff.botId,
            path: safeSpacePath,
          })) as { ok?: boolean } | undefined
          if (res?.ok) {
            return { ok: true, botLink: true, anchor, digest, revealedFile: file.name }
          }
        }
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          openBotId: handoff.botId,
          openBotSpacePath: safeSpacePath,
        }
      }
    }
    if (entry.kind === 'bot_change' && target === 'open_bot') {
      const botId =
        entry.outcome?.kind === 'done' && entry.action !== 'delete'
          ? (entry.outcome.botId ?? entry.botId)
          : entry.botId
      if (!botId) throw new PreviewError('not_found')
      return { ok: true, botLink: true, anchor, digest, openBotId: botId }
    }
    if (entry.kind === 'bot_handoff') {
      if (target === 'open_bot') {
        return { ok: true, botLink: true, anchor, digest, openBotId: entry.botId }
      }
      if (target.startsWith('dispatch:')) {
        const idx = Number(target.slice('dispatch:'.length))
        const item = Array.isArray(entry.dispatches) ? entry.dispatches[idx] : undefined
        if (!item?.sessionId) throw new PreviewError('not_found')
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          openSessionId: item.sessionId,
          openBotId: entry.botId,
        }
      }
    }
    if (entry.kind === 'bot_dispatch') {
      if (target === 'open_session') {
        if (!entry.sessionId) throw new PreviewError('not_found')
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          openSessionId: entry.sessionId,
          openBotId: entry.botId,
        }
      }
      if (target === 'copy_session') {
        if (!entry.sessionId) throw new PreviewError('not_found')
        const res = (await this.context.port.request('bots.copyAsMySession', {
          sessionId: entry.sessionId,
        })) as { sessionId?: string; id?: string } | undefined
        const copiedId =
          typeof res?.sessionId === 'string' && res.sessionId.trim()
            ? res.sessionId.trim()
            : typeof res?.id === 'string' && res.id.trim()
              ? res.id.trim()
              : undefined
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          copied: true,
          ...(copiedId ? { openSessionId: copiedId } : {}),
        }
      }
    }
    if (entry.kind === 'bot_delivery' && target === 'open_session') {
      if (!entry.sessionId) throw new PreviewError('not_found')
      return {
        ok: true,
        botLink: true,
        anchor,
        digest,
        openSessionId: entry.sessionId,
        openBotId: entry.botId,
      }
    }
    if (entry.kind === 'bot_work_request' && target === 'open_session') {
      return {
        ok: true,
        botLink: true,
        anchor,
        digest,
        openSessionId: entry.workSessionId,
      }
    }
    if (entry.kind === 'bot_receipt' && target.startsWith('job:')) {
      const idx = Number(target.slice('job:'.length))
      const job = Array.isArray(entry.jobs) ? entry.jobs[idx] : undefined
      if (!job) throw new PreviewError('not_found')
      return {
        ok: true,
        botLink: true,
        anchor,
        digest,
        ...(job.sessionId ? { openSessionId: job.sessionId } : {}),
        openBotId: entry.botId,
      }
    }
    if (entry.kind === 'task_delivery') {
      const taskId =
        typeof entry.taskId === 'string' &&
        entry.taskId.trim().length > 0 &&
        !FORBIDDEN_ID_RE.test(entry.taskId)
          ? entry.taskId.trim()
          : null
      if (!taskId) throw new PreviewError('not_found')
      if (target === 'open_task') {
        return { ok: true, botLink: true, anchor, digest, openTaskId: taskId }
      }
      if (target.startsWith('deliverable:')) {
        const idx = Number(target.slice('deliverable:'.length))
        const item = Array.isArray(entry.deliverables) ? entry.deliverables[idx] : undefined
        if (!item) throw new PreviewError('not_found')
        if (item.kind === 'document') {
          const artifactId =
            typeof item.artifactId === 'string' &&
            item.artifactId.trim().length > 0 &&
            !FORBIDDEN_ID_RE.test(item.artifactId)
              ? item.artifactId.trim()
              : null
          if (!artifactId) throw new PreviewError('not_found')
          return { ok: true, botLink: true, anchor, digest, openArtifactId: artifactId }
        }
        if (item.kind === 'pull_request' || item.kind === 'link') {
          const rawUrl = typeof item.url === 'string' ? item.url.trim() : ''
          if (!rawUrl || rawUrl.length > 2048 || FORBIDDEN_ID_RE.test(rawUrl)) {
            throw new PreviewError('invalid_request')
          }
          let parsed: URL
          try {
            parsed = new URL(rawUrl)
          } catch {
            throw new PreviewError('invalid_request')
          }
          if (
            (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') ||
            parsed.username !== '' ||
            parsed.password !== ''
          ) {
            throw new PreviewError('invalid_request')
          }
          return { ok: true, botLink: true, anchor, digest, openUrl: rawUrl }
        }
        throw new PreviewError('operation_restricted')
      }
      if (target === 'save_workflow') {
        if (!entry.written) throw new PreviewError('operation_restricted')
        const rawSaved = await this.context.port.request('tasks.saveWorkflow', { taskId })
        const savedId =
          rawSaved && typeof rawSaved.id === 'string' && rawSaved.id.trim().length > 0
            ? rawSaved.id.trim().slice(0, 64)
            : taskId
        const savedName =
          rawSaved && typeof rawSaved.name === 'string' && rawSaved.name.trim().length > 0
            ? rawSaved.name.trim().slice(0, 160)
            : entry.title.slice(0, 160)
        const approval = rawSaved && typeof rawSaved.approval === 'string' ? rawSaved.approval : ''
        const usable =
          Boolean(
            rawSaved && typeof rawSaved.workflow === 'object' && rawSaved.workflow !== null,
          ) &&
          Array.isArray(rawSaved?.problems) &&
          rawSaved.problems.length === 0 &&
          rawSaved?.enabled !== false &&
          (approval === 'approved' || approval === 'official')
        return {
          ok: true,
          botLink: true,
          anchor,
          digest,
          savedWorkflow: { id: savedId, name: savedName, usable },
        }
      }
      if (target === 'publish_workflow') {
        if (!entry.written) throw new PreviewError('operation_restricted')
        await this.context.port.request('tasks.publishWorkflow', { taskId })
        return { ok: true, botLink: true, anchor, digest, publishAsked: true }
      }
      throw new PreviewError('operation_restricted')
    }
    if (entry.kind === 'bot_notice' && target === 'job:0') {
      return {
        ok: true,
        botLink: true,
        anchor,
        digest,
        ...(entry.job.sessionId ? { openSessionId: entry.job.sessionId } : {}),
        openBotId: entry.botId,
      }
    }
    throw new PreviewError('operation_restricted')
  }
}
