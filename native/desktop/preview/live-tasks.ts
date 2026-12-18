// Live tasks service for GPUI --live mode. Connects real `tasks.*` host methods with
// strict parameter validation, current round/step ownership guards, and credential-free
// whitelist projection.
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { PortRequestError } from '@shared/port-rpc'
import {
  AUTO_MODEL_ID_CHARS,
  canRunWorkflowSteps,
  DELIVERABLE_DETAIL_CHARS,
  DELIVERABLE_TITLE_CHARS,
  DELIVERABLE_URL_CHARS,
  MAX_STEP_INPUT_CHOICES,
  MAX_TASK_NOTES,
  MAX_WORKFLOW_STEPS,
  outcomeName,
  STEP_HOST_CHARS,
  STEP_INPUT_CHOICE_CHARS,
  STEP_INPUT_PLACEHOLDER_CHARS,
  stepModeOf,
  stepName,
  stepPrefixOf,
  TASK_NOTE_CHARS,
  TASK_TEXT_CHARS,
  TASK_TITLE_CHARS,
  WORKFLOW_ID_CHARS,
  WORKFLOW_NAME_CHARS,
  WORKFLOW_SHORT_NAME_CHARS,
  workflowShortName,
  workflowText,
  type BlockedReason,
  type CircuitBreakerKind,
  type HandIn,
  type RoundState,
  type RoundView,
  type StepBy,
  type StepMode,
  type StepPick,
  type StepState,
  type StuckReason,
  type TaskDeliverable,
  type TaskEnd,
  type TaskNeed,
  type TaskStatus,
  type TaskView,
  type WorkflowStep,
} from '@shared/workflow'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_ID_CHARS = 64
const MAX_OUTCOME_CHARS = 60
const MAX_EFFORT_CHARS = 64
const MAX_BRANCH_CHARS = 240
const MAX_DISPLAY_CHARS = 240
const MAX_DETAIL_CHARS = 600
const MAX_PROMPT_PREVIEW_CHARS = 4_000
const MAX_ROUNDS = 200
const MAX_NEEDS = 40
const MAX_DELIVERABLES = 40
const MAX_CONFLICTS = 20
const MAX_MISSING_TOOLS = 20

const TASK_STATUSES = new Set<TaskStatus>(['running', 'done', 'dropped', 'cancelled'])
const TASK_ENDS = new Set<TaskEnd>(['done', 'dropped'])
const STEP_STATES = new Set<StepState>([
  'not_reached',
  'waiting',
  'running',
  'needs_you',
  'error',
  'done',
])
const ROUND_STATES = new Set<RoundState>([
  'queued',
  'starting',
  'working',
  'picking',
  'reviewing',
  'person',
  'stuck',
  'done',
  'stopped',
])
const LIVE_ROUND_STATES = new Set<RoundState>([
  'queued',
  'starting',
  'working',
  'picking',
  'reviewing',
  'person',
  'stuck',
])
const REOPEN_ROUND_STATES = new Set<RoundState>(['stuck', 'working', 'picking', 'stopped', 'done'])
const SESSION_STATUSES = new Set([
  'starting',
  'running',
  'awaiting_permission',
  'ready',
  'closed',
  'failed',
  'auth_required',
])
const STUCK_REASONS = new Set<StuckReason>([
  'send_back_limit',
  'no_report',
  'no_pick',
  'picks_refused',
  'session_gone',
  'start_failed',
  'merge_failed',
])
const STEP_BYS = new Set<StepBy>(['agent', 'you'])
const HAND_INS = new Set<HandIn>(['document', 'outcome', 'note'])
const BREAKER_KINDS = new Set<CircuitBreakerKind>(['max_rounds', 'max_duration'])

const WORKFLOW_HASH_RE = /^[0-9a-f]{64}$/
const DRAFT_WORKFLOW_ID_RE = /^draft:[a-z2-7]{12}$/
const WORKFLOW_APPROVALS = new Set(['approved', 'pending', 'changed', 'official'])

const LIST_KEYS = new Set(['action'])
const GET_KEYS = new Set(['action', 'taskId'])
const REVIEW_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'approve', 'note'])
const ANSWER_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'outcome', 'note'])
const TRIGGER_INPUT_KEYS = new Set([
  'action',
  'taskId',
  'stepId',
  'roundId',
  'text',
  'choice',
  'outcome',
])
const RETRY_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'note'])
const CANCEL_KEYS = new Set(['action', 'taskId', 'confirmed'])
const PIN_KEYS = new Set(['action', 'taskId', 'stepId', 'pick'])
const PIN_PICK_KEYS = new Set(['agentId', 'model', 'effort'])
const NOTE_KEYS = new Set(['action', 'taskId', 'text'])
const UPDATE_KEYS = new Set(['action', 'taskId', 'pinned', 'unread'])
const COMPLETE_STEP_KEYS = new Set([
  'action',
  'taskId',
  'stepId',
  'roundId',
  'outcome',
  'note',
  'confirmed',
])
const RETRIGGER_STEP_KEYS = new Set([
  'action',
  'taskId',
  'stepId',
  'expectedRoundId',
  'text',
  'choice',
  'outcome',
  'confirmed',
])
const CLEAR_ASKING_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'confirmed'])
const REOPEN_ROUND_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'note', 'confirmed'])
const SESSIONS_KEYS = new Set(['action', 'taskId'])
const SAVE_WORKFLOW_KEYS = new Set(['action', 'taskId', 'expectedWorkflowHash', 'confirmed'])

type ParsedRequest =
  | { action: 'list' }
  | { action: 'get'; taskId: string }
  | {
      action: 'review'
      taskId: string
      stepId: string
      roundId: string
      approve: boolean
      note?: string
    }
  | {
      action: 'answer'
      taskId: string
      stepId: string
      roundId: string
      outcome: string
      note?: string
    }
  | {
      action: 'triggerInput'
      taskId: string
      stepId: string
      roundId: string
      text?: string
      choice?: string
      outcome?: string
    }
  | {
      action: 'retry'
      taskId: string
      stepId: string
      roundId?: string
      note?: string
    }
  | { action: 'cancel'; taskId: string; confirmed: true }
  | { action: 'pin'; taskId: string; stepId: string; pick: WireStepPick | null }
  | { action: 'note'; taskId: string; text: string }
  | { action: 'update'; taskId: string; pinned?: boolean; unread?: boolean }
  | {
      action: 'completeStep'
      taskId: string
      stepId: string
      roundId: string
      outcome?: string
      note?: string
      confirmed: true
    }
  | {
      action: 'retriggerStep'
      taskId: string
      stepId: string
      expectedRoundId: string | null
      text?: string
      choice?: string
      outcome?: string
      confirmed: true
    }
  | { action: 'clearAsking'; taskId: string; stepId: string; roundId: string; confirmed: true }
  | {
      action: 'reopenRound'
      taskId: string
      stepId: string
      roundId: string
      note?: string
      confirmed: true
    }
  | { action: 'sessions'; taskId: string }
  | {
      action: 'saveWorkflow'
      taskId: string
      expectedWorkflowHash: string
      confirmed: true
    }

export interface WireStepPick {
  agentId: string
  model?: string | null
  effort?: string | null
}

export interface WireTaskStepSummary {
  id: string
  name: string
  prefix?: string
  mode?: StepMode
  state: StepState
  rounds: number
  agentId?: string
  sessionId?: string
  startedAt?: number
  endedAt?: number
}

export interface WireTaskSummary {
  id: string
  projectPath?: string
  projectName: string
  title: string
  workflowId: string
  workflowName: string
  workflowShortName?: string
  status: TaskStatus
  end?: TaskEnd
  at?: number
  stepTotal: number
  stepDone: number
  needsYou: boolean
  needKinds: string[]
  error: boolean
  running: boolean
  branch?: string
  agents: string[]
  pinned: boolean
  archived: boolean
  unread: boolean
  createdAt: number
  updatedAt: number
  endedAt?: number
  steps: WireTaskStepSummary[]
}

export interface WireWorkflowOutcome {
  name: string
  label: string
  to: string[]
  end?: TaskEnd
}

export interface WireStepInputConfig {
  placeholder?: string
  required: boolean
  choices?: string[]
}

export interface WireWorkflowStep {
  id: string
  name: string
  prefix?: string
  mode: StepMode
  by: StepBy
  handIn: HandIn
  youReview: boolean
  prompt: string
  outcomes: WireWorkflowOutcome[]
  input?: WireStepInputConfig
  host?: string
}

export interface WireRoundDocument {
  artifactId: string
  version: number
  title: string
}

export interface WireRoundSentBack {
  stepId: string
  roundId: string
  note?: string
  commentCount: number
  by: 'agent' | 'person'
  count: number
  limit: number
}

export interface WireRoundStuck {
  reason: StuckReason
  detail?: string
}

export interface WireRoundUserInput {
  text?: string
  choice?: string
  at: number
}

export interface WireRoundView {
  id: string
  stepId: string
  n: number
  state: RoundState
  agentId?: string
  model?: string
  effort?: string
  sessionId?: string
  hostName?: string
  branch?: string
  queuedAt: number
  startedAt?: number
  endedAt?: number
  outcome?: string
  note?: string
  document?: WireRoundDocument
  sentBack?: WireRoundSentBack
  stuck?: WireRoundStuck
  asking: boolean
  awaitingUser: boolean
  pausedByCircuitBreaker: boolean
  userInput?: WireRoundUserInput
}

export interface WireTaskNote {
  at: number
  text: string
}

export interface WireWaitingStep {
  stepId: string
  since: number
  blockedKind?: string
}

export type WireTaskNeed =
  | { kind: 'review'; stepId: string; roundId: string }
  | { kind: 'person'; stepId: string; roundId: string }
  | { kind: 'asking'; stepId: string; roundId: string; sessionId: string; hostName?: string }
  | {
      kind: 'blocked'
      stepId: string
      reasonKind: BlockedReason['kind']
      agentId?: string
      resetsAt?: number
      why?: string
      missing?: string[]
      host?: string
      conflict?: string
    }
  | { kind: 'stuck'; stepId: string; roundId: string; reason: StuckReason; detail?: string }
  | { kind: 'end_merge'; stepId: string; conflicts: string[]; error?: string }
  | {
      kind: 'circuit_breaker'
      stepId: string
      reason: CircuitBreakerKind
      rounds: number
      elapsedMs: number
      limit: number
    }

export type WireTaskDeliverable =
  | { kind: 'pull_request'; url: string }
  | { kind: 'document'; artifactId: string; version: number; title: string }
  | { kind: 'file'; title: string; detail?: string }
  | { kind: 'link'; title: string; detail?: string; url: string }

export interface WireSavedWorkflowRef {
  id: string
  name: string
  approval: string
  hash: string
  usable: boolean
}

export interface WireTaskSaveWorkflowState {
  eligible: boolean
  workflowHash?: string
  workflowDescription?: string
  saved?: WireSavedWorkflowRef
}

export interface WireTaskView extends WireTaskSummary {
  text: string
  workflowSteps: WireWorkflowStep[]
  pins: Record<string, WireStepPick>
  notes: WireTaskNote[]
  rounds: WireRoundView[]
  waiting: WireWaitingStep[]
  needs: WireTaskNeed[]
  deliverables: WireTaskDeliverable[]
  circuitBreakerTripped: boolean
  saveWorkflow: WireTaskSaveWorkflowState
}

export interface WireTasksListResult {
  action: 'list'
  revision: number
  tasks: WireTaskSummary[]
}

export interface WireTaskSession {
  id: string
  agentId: string
  title?: string
  status: string
  permissionCount: number
  updatedAt: number
  stepId?: string
  roundId?: string
}

export interface WireTaskSessionsResult {
  action: 'sessions'
  revision: number
  taskId: string
  sessions: WireTaskSession[]
}

export interface WireSaveWorkflowResult {
  action: 'saveWorkflow'
  revision: number
  task: WireTaskView
  workflow: WireSavedWorkflowRef
}

export interface WireTaskResult {
  action:
    | 'get'
    | 'review'
    | 'answer'
    | 'triggerInput'
    | 'retry'
    | 'cancel'
    | 'pin'
    | 'note'
    | 'update'
    | 'completeStep'
    | 'retriggerStep'
    | 'clearAsking'
    | 'reopenRound'
  revision: number
  task: WireTaskView
}

export interface WireTaskChangedEvent {
  event: 'changed'
  revision: number
  task: WireTaskView
}

export interface WireTaskRemovedEvent {
  event: 'removed'
  revision: number
  taskId: string
}

interface KnownStepMeta {
  id: string
  by: StepBy
  mode: StepMode
  outcomes: string[]
  inputRequired: boolean
  inputChoices: string[] | null
}

interface KnownRoundMeta {
  id: string
  stepId: string
  n: number
  state: RoundState
  asking: boolean
  stuckReason?: StuckReason
}

interface KnownTaskView {
  id: string
  status: TaskStatus
  circuitBreakerTripped: boolean
  saveEligible: boolean
  workflowHash?: string
  savedWorkflow?: WireSavedWorkflowRef
  steps: Map<string, KnownStepMeta>
  rounds: KnownRoundMeta[]
  needs: WireTaskNeed[]
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasForbiddenMultilineChars(value: string): boolean {
  // Allow tabs and newlines in free-form notes/prompts while rejecting NUL,
  // other control characters, and isolated UTF-16 surrogates.
  // eslint-disable-next-line no-control-regex
  return /[\x00-\x08\x0b\x0c\x0e-\x1f\x7f\ud800-\udfff]/u.test(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRequiredId(value: unknown, maxLen: number = MAX_ID_CHARS): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen || hasControlOrSurrogate(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseOptionalId(value: unknown, maxLen: number = MAX_ID_CHARS): string | undefined {
  if (value === undefined) return undefined
  return parseRequiredId(value, maxLen)
}

function parseOptionalMultiline(value: unknown, maxLen: number): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  if (hasForbiddenMultilineChars(value)) throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed) return undefined
  if (trimmed.length > maxLen) throw new PreviewError('text_too_long')
  return trimmed
}

function parseOptionalSingleLine(value: unknown, maxLen: number): string | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed) return undefined
  if (hasControlOrSurrogate(trimmed)) throw new PreviewError('invalid_request')
  if (trimmed.length > maxLen) throw new PreviewError('text_too_long')
  return trimmed
}

function parsePinPick(value: unknown): WireStepPick | null {
  if (value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  checkAllowedKeys(value, PIN_PICK_KEYS)
  const agentId = parseRequiredId(value.agentId, MAX_ID_CHARS)
  if (!isAgentId(agentId) || harnessOf(agentId) === 'fake-agent' || !canRunWorkflowSteps(agentId)) {
    throw new PreviewError('invalid_request')
  }
  let model: string | null = null
  if (value.model !== undefined && value.model !== null) {
    if (typeof value.model !== 'string') throw new PreviewError('invalid_request')
    const trimmed = value.model.trim()
    if (trimmed.length > AUTO_MODEL_ID_CHARS || hasControlOrSurrogate(trimmed)) {
      throw new PreviewError('invalid_request')
    }
    model = trimmed || null
  }
  let effort: string | null = null
  if (value.effort !== undefined && value.effort !== null) {
    if (typeof value.effort !== 'string') throw new PreviewError('invalid_request')
    const trimmed = value.effort.trim()
    if (trimmed.length > MAX_EFFORT_CHARS || hasControlOrSurrogate(trimmed)) {
      throw new PreviewError('invalid_request')
    }
    effort = trimmed || null
  }
  return { agentId, model, effort }
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'list': {
      checkAllowedKeys(data, LIST_KEYS)
      return { action: 'list' }
    }
    case 'get': {
      checkAllowedKeys(data, GET_KEYS)
      return { action: 'get', taskId: parseRequiredId(data.taskId) }
    }
    case 'review': {
      checkAllowedKeys(data, REVIEW_KEYS)
      if (typeof data.approve !== 'boolean') throw new PreviewError('invalid_request')
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      if (!data.approve && !note) throw new PreviewError('empty_text')
      return {
        action: 'review',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
        approve: data.approve,
        ...(note !== undefined ? { note } : {}),
      }
    }
    case 'answer': {
      checkAllowedKeys(data, ANSWER_KEYS)
      const outcome = parseRequiredId(data.outcome, MAX_OUTCOME_CHARS)
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      return {
        action: 'answer',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
        outcome,
        ...(note !== undefined ? { note } : {}),
      }
    }
    case 'triggerInput': {
      checkAllowedKeys(data, TRIGGER_INPUT_KEYS)
      const text = parseOptionalMultiline(data.text, TASK_TEXT_CHARS)
      const choice = parseOptionalSingleLine(data.choice, STEP_INPUT_CHOICE_CHARS)
      const outcome = parseOptionalId(data.outcome, MAX_OUTCOME_CHARS)
      return {
        action: 'triggerInput',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
        ...(text !== undefined ? { text } : {}),
        ...(choice !== undefined ? { choice } : {}),
        ...(outcome !== undefined ? { outcome } : {}),
      }
    }
    case 'retry': {
      checkAllowedKeys(data, RETRY_KEYS)
      const roundId = parseOptionalId(data.roundId)
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      return {
        action: 'retry',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        ...(roundId !== undefined ? { roundId } : {}),
        ...(note !== undefined ? { note } : {}),
      }
    }
    case 'cancel': {
      checkAllowedKeys(data, CANCEL_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      return {
        action: 'cancel',
        taskId: parseRequiredId(data.taskId),
        confirmed: true,
      }
    }
    case 'pin': {
      checkAllowedKeys(data, PIN_KEYS)
      return {
        action: 'pin',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        pick: parsePinPick(data.pick),
      }
    }
    case 'note': {
      checkAllowedKeys(data, NOTE_KEYS)
      if (typeof data.text !== 'string') throw new PreviewError('invalid_request')
      if (hasForbiddenMultilineChars(data.text)) throw new PreviewError('invalid_request')
      const text = data.text.trim()
      if (!text) throw new PreviewError('empty_text')
      if (text.length > TASK_NOTE_CHARS) throw new PreviewError('text_too_long')
      return {
        action: 'note',
        taskId: parseRequiredId(data.taskId),
        text,
      }
    }
    case 'update': {
      checkAllowedKeys(data, UPDATE_KEYS)
      if (data.pinned !== undefined && typeof data.pinned !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (data.unread !== undefined && typeof data.unread !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (data.pinned === undefined && data.unread === undefined) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'update',
        taskId: parseRequiredId(data.taskId),
        ...(data.pinned !== undefined ? { pinned: data.pinned } : {}),
        ...(data.unread !== undefined ? { unread: data.unread } : {}),
      }
    }
    case 'completeStep': {
      checkAllowedKeys(data, COMPLETE_STEP_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      const outcome = parseOptionalId(data.outcome, MAX_OUTCOME_CHARS)
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      return {
        action: 'completeStep',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
        ...(outcome !== undefined ? { outcome } : {}),
        ...(note !== undefined ? { note } : {}),
        confirmed: true,
      }
    }
    case 'retriggerStep': {
      checkAllowedKeys(data, RETRIGGER_STEP_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      const expectedRoundId =
        data.expectedRoundId === null ? null : parseRequiredId(data.expectedRoundId)
      const text = parseOptionalMultiline(data.text, TASK_TEXT_CHARS)
      const choice = parseOptionalSingleLine(data.choice, STEP_INPUT_CHOICE_CHARS)
      const outcome = parseOptionalId(data.outcome, MAX_OUTCOME_CHARS)
      return {
        action: 'retriggerStep',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        expectedRoundId,
        ...(text !== undefined ? { text } : {}),
        ...(choice !== undefined ? { choice } : {}),
        ...(outcome !== undefined ? { outcome } : {}),
        confirmed: true,
      }
    }
    case 'clearAsking': {
      checkAllowedKeys(data, CLEAR_ASKING_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      return {
        action: 'clearAsking',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
        confirmed: true,
      }
    }
    case 'reopenRound': {
      checkAllowedKeys(data, REOPEN_ROUND_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      return {
        action: 'reopenRound',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
        ...(note !== undefined ? { note } : {}),
        confirmed: true,
      }
    }
    case 'sessions': {
      checkAllowedKeys(data, SESSIONS_KEYS)
      return { action: 'sessions', taskId: parseRequiredId(data.taskId) }
    }
    case 'saveWorkflow': {
      checkAllowedKeys(data, SAVE_WORKFLOW_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      const expectedWorkflowHash = parseRequiredId(data.expectedWorkflowHash, 64)
      if (!WORKFLOW_HASH_RE.test(expectedWorkflowHash)) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'saveWorkflow',
        taskId: parseRequiredId(data.taskId),
        expectedWorkflowHash,
        confirmed: true,
      }
    }
    default:
      throw new PreviewError('unsupported_op')
  }
}

function sanitizeLine(value: unknown, maxLen: number): string | undefined {
  if (typeof value !== 'string') return undefined
  const trimmed = value.replace(/[\r\n\t]+/g, ' ').trim()
  if (!trimmed || hasControlOrSurrogate(trimmed)) return undefined
  return trimmed.length > maxLen ? `${trimmed.slice(0, maxLen - 1)}…` : trimmed
}

function sanitizeMultiline(value: unknown, maxLen: number): string | undefined {
  if (typeof value !== 'string') return undefined
  const trimmed = value.trim()
  if (!trimmed || hasForbiddenMultilineChars(trimmed)) return undefined
  return trimmed.length > maxLen ? `${trimmed.slice(0, maxLen - 1)}…` : trimmed
}

function sanitizeTimestamp(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined
}

function sanitizeUrlWithoutCredentials(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > DELIVERABLE_URL_CHARS || hasControlOrSurrogate(trimmed)) {
    return undefined
  }
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return undefined
    if (parsed.username !== '' || parsed.password !== '') return undefined
    return trimmed
  } catch {
    return undefined
  }
}

function folderBasename(projectPath: unknown): string {
  if (typeof projectPath !== 'string') return ''
  const trimmed = projectPath.trim().replace(/[\\/]+$/, '')
  if (!trimmed || hasControlOrSurrogate(trimmed)) return ''
  const sep = Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\'))
  const base = sep >= 0 ? trimmed.slice(sep + 1) : trimmed
  return sanitizeLine(base, MAX_DISPLAY_CHARS) ?? ''
}

function isFakeAgentId(agentId: unknown): boolean {
  return typeof agentId === 'string' && isAgentId(agentId) && harnessOf(agentId) === 'fake-agent'
}

function sanitizeAgentId(value: unknown): string | undefined {
  const id = sanitizeLine(value, MAX_ID_CHARS)
  if (!id || isFakeAgentId(id)) return undefined
  return id
}

function projectStepSummary(raw: unknown): WireTaskStepSummary | null {
  if (!isRecord(raw)) return null
  const id = sanitizeLine(raw.id, MAX_ID_CHARS)
  const name = sanitizeLine(raw.name, MAX_DISPLAY_CHARS)
  const state =
    typeof raw.state === 'string' && STEP_STATES.has(raw.state as StepState)
      ? (raw.state as StepState)
      : null
  if (!id || !name || !state) return null
  const prefix = sanitizeLine(raw.prefix, MAX_DISPLAY_CHARS)
  const mode =
    raw.mode === 'auto' || raw.mode === 'input' || raw.mode === 'collab' || raw.mode === 'review'
      ? raw.mode
      : undefined
  const rounds =
    typeof raw.rounds === 'number' && Number.isSafeInteger(raw.rounds) && raw.rounds >= 0
      ? raw.rounds
      : 0
  const agentId = sanitizeAgentId(raw.agentId)
  const sessionId = sanitizeLine(raw.sessionId, MAX_ID_CHARS)
  const startedAt = sanitizeTimestamp(raw.startedAt)
  const endedAt = sanitizeTimestamp(raw.endedAt)
  return {
    id,
    name,
    ...(prefix !== undefined ? { prefix } : {}),
    ...(mode !== undefined ? { mode } : {}),
    state,
    rounds,
    ...(agentId !== undefined ? { agentId } : {}),
    ...(sessionId !== undefined ? { sessionId } : {}),
    ...(startedAt !== undefined ? { startedAt } : {}),
    ...(endedAt !== undefined ? { endedAt } : {}),
  }
}

type ProjectPathResolver = (rawPath: unknown) => string | undefined

function projectTaskSummary(
  raw: unknown,
  resolveProjectPath?: ProjectPathResolver,
): WireTaskSummary | null {
  if (!isRecord(raw)) return null
  const id = sanitizeLine(raw.id, MAX_ID_CHARS)
  const title = sanitizeLine(raw.title, TASK_TITLE_CHARS)
  const workflowId = sanitizeLine(raw.workflowId, WORKFLOW_ID_CHARS)
  const workflowName = sanitizeLine(raw.workflowName, WORKFLOW_NAME_CHARS)
  const status =
    typeof raw.status === 'string' && TASK_STATUSES.has(raw.status as TaskStatus)
      ? (raw.status as TaskStatus)
      : null
  const createdAt = sanitizeTimestamp(raw.createdAt)
  const updatedAt = sanitizeTimestamp(raw.updatedAt)
  if (
    !id ||
    !title ||
    !workflowId ||
    !workflowName ||
    !status ||
    createdAt === undefined ||
    updatedAt === undefined
  ) {
    return null
  }
  const rawAgents = Array.isArray(raw.agents) ? raw.agents : []
  if (rawAgents.length > 0 && rawAgents.every((a) => isFakeAgentId(a))) return null
  const agents: string[] = []
  for (const agent of rawAgents) {
    const clean = sanitizeAgentId(agent)
    if (clean && !agents.includes(clean)) agents.push(clean)
  }

  const rawSteps = Array.isArray(raw.steps) ? raw.steps.slice(0, MAX_WORKFLOW_STEPS) : []
  const steps: WireTaskStepSummary[] = []
  for (const step of rawSteps) {
    const projected = projectStepSummary(step)
    if (projected) steps.push(projected)
  }
  const stepDone = steps.filter((s) => s.state === 'done').length
  const workflowShort = sanitizeLine(raw.workflowShortName, WORKFLOW_SHORT_NAME_CHARS)
  const end =
    typeof raw.end === 'string' && TASK_ENDS.has(raw.end as TaskEnd)
      ? (raw.end as TaskEnd)
      : undefined
  const at =
    typeof raw.at === 'number' && Number.isSafeInteger(raw.at) && raw.at > 0 ? raw.at : undefined
  const needKinds = Array.isArray(raw.needKinds)
    ? raw.needKinds
        .map((k) => sanitizeLine(k, 40))
        .filter((k): k is string => k !== undefined)
        .slice(0, MAX_NEEDS)
    : []
  const branch = sanitizeLine(raw.branch, MAX_BRANCH_CHARS)
  const endedAt = sanitizeTimestamp(raw.endedAt)
  const projectPath = resolveProjectPath ? resolveProjectPath(raw.projectPath) : undefined

  return {
    id,
    ...(projectPath !== undefined ? { projectPath } : {}),
    projectName: folderBasename(raw.projectPath),
    title,
    workflowId,
    workflowName,
    ...(workflowShort !== undefined ? { workflowShortName: workflowShort } : {}),
    status,
    ...(end !== undefined ? { end } : {}),
    ...(at !== undefined ? { at } : {}),
    stepTotal: steps.length,
    stepDone,
    needsYou: raw.needsYou === true,
    needKinds,
    error: raw.error === true,
    running: raw.running === true,
    ...(branch !== undefined ? { branch } : {}),
    agents,
    pinned: raw.pinnedAt !== null && raw.pinnedAt !== undefined,
    archived: raw.archivedAt !== null && raw.archivedAt !== undefined,
    unread: raw.unread === true,
    createdAt,
    updatedAt,
    ...(endedAt !== undefined ? { endedAt } : {}),
    steps,
  }
}

function projectStepPick(raw: unknown): WireStepPick | null {
  if (!isRecord(raw)) return null
  const agentId = sanitizeAgentId(raw.agentId)
  if (!agentId) return null
  const model = sanitizeLine(raw.model, AUTO_MODEL_ID_CHARS) ?? null
  const effort = sanitizeLine(raw.effort, MAX_EFFORT_CHARS) ?? null
  return { agentId, model, effort }
}

function projectWorkflowStep(
  raw: WorkflowStep,
  workflow: TaskView['workflow'],
  locale: string,
): WireWorkflowStep | null {
  const id = sanitizeLine(raw.id, MAX_ID_CHARS)
  if (!id) return null
  const localizedName = sanitizeLine(stepName(workflow, id, locale), MAX_DISPLAY_CHARS)
  const name = localizedName ?? sanitizeLine(raw.name, MAX_DISPLAY_CHARS)
  if (!name) return null
  const prefix = sanitizeLine(stepPrefixOf(workflow, id, locale), MAX_DISPLAY_CHARS)
  const by: StepBy = STEP_BYS.has(raw.by) ? raw.by : 'agent'
  const handIn: HandIn = HAND_INS.has(raw.handIn) ? raw.handIn : 'note'
  const mode = stepModeOf(raw)
  const prompt = sanitizeMultiline(raw.prompt, MAX_PROMPT_PREVIEW_CHARS) ?? ''
  const outcomes: WireWorkflowOutcome[] = []
  for (const outcome of (raw.outcomes ?? []).slice(0, 12)) {
    const oName = sanitizeLine(outcome.name, MAX_OUTCOME_CHARS)
    if (!oName) continue
    const oLabel =
      sanitizeLine(outcomeName(workflow, id, oName, locale), MAX_DISPLAY_CHARS) ?? oName
    const to = Array.isArray(outcome.to)
      ? outcome.to
          .map((t) => sanitizeLine(t, MAX_ID_CHARS))
          .filter((t): t is string => t !== undefined)
      : []
    const end =
      typeof outcome.end === 'string' && TASK_ENDS.has(outcome.end) ? outcome.end : undefined
    outcomes.push({ name: oName, label: oLabel, to, ...(end !== undefined ? { end } : {}) })
  }
  let input: WireStepInputConfig | undefined
  if (raw.input && isRecord(raw.input)) {
    const placeholder = sanitizeLine(raw.input.placeholder, STEP_INPUT_PLACEHOLDER_CHARS)
    const required = raw.input.required !== false
    const choices = Array.isArray(raw.input.choices)
      ? raw.input.choices
          .map((c) => sanitizeLine(c, STEP_INPUT_CHOICE_CHARS))
          .filter((c): c is string => c !== undefined)
          .slice(0, MAX_STEP_INPUT_CHOICES)
      : undefined
    input = {
      ...(placeholder !== undefined ? { placeholder } : {}),
      required,
      ...(choices && choices.length > 0 ? { choices } : {}),
    }
  }
  const host = sanitizeLine(raw.host, STEP_HOST_CHARS)
  return {
    id,
    name,
    ...(prefix !== undefined ? { prefix } : {}),
    mode,
    by,
    handIn,
    youReview: raw.youReview === true,
    prompt,
    outcomes,
    ...(input !== undefined ? { input } : {}),
    ...(host !== undefined ? { host } : {}),
  }
}

function projectRound(raw: RoundView): WireRoundView | null {
  if (!isRecord(raw)) return null
  const id = sanitizeLine(raw.id, MAX_ID_CHARS)
  const stepId = sanitizeLine(raw.stepId, MAX_ID_CHARS)
  const state = typeof raw.state === 'string' && ROUND_STATES.has(raw.state) ? raw.state : null
  const queuedAt = sanitizeTimestamp(raw.queuedAt)
  if (!id || !stepId || !state || queuedAt === undefined) return null
  const n = typeof raw.n === 'number' && Number.isSafeInteger(raw.n) && raw.n > 0 ? raw.n : 1
  const pick = raw.by ? projectStepPick(raw.by) : null
  const sessionId = sanitizeLine(raw.sessionId, MAX_ID_CHARS)
  const hostName = sanitizeLine(raw.hostName, STEP_HOST_CHARS)
  const branch = sanitizeLine(raw.branch, MAX_BRANCH_CHARS)
  const startedAt = sanitizeTimestamp(raw.startedAt)
  const endedAt = sanitizeTimestamp(raw.endedAt)
  const outcome = sanitizeLine(raw.outcome, MAX_OUTCOME_CHARS)
  const note = sanitizeMultiline(raw.note, MAX_PROMPT_PREVIEW_CHARS)

  let document: WireRoundDocument | undefined
  if (raw.document && isRecord(raw.document)) {
    const artifactId = sanitizeLine(raw.document.artifactId, MAX_ID_CHARS)
    const title = sanitizeLine(raw.document.title, DELIVERABLE_TITLE_CHARS)
    const version =
      typeof raw.document.version === 'number' &&
      Number.isSafeInteger(raw.document.version) &&
      raw.document.version > 0
        ? raw.document.version
        : undefined
    if (artifactId && title && version !== undefined) {
      document = { artifactId, version, title }
    }
  }

  let sentBack: WireRoundSentBack | undefined
  if (raw.sentBack && isRecord(raw.sentBack)) {
    const sbStepId = sanitizeLine(raw.sentBack.stepId, MAX_ID_CHARS)
    const sbRoundId = sanitizeLine(raw.sentBack.roundId, MAX_ID_CHARS)
    const sbBy =
      raw.sentBack.by === 'agent' || raw.sentBack.by === 'person' ? raw.sentBack.by : null
    if (sbStepId && sbRoundId && sbBy) {
      const sbNote = sanitizeMultiline(raw.sentBack.note, MAX_DETAIL_CHARS)
      const commentCount = Array.isArray(raw.sentBack.comments) ? raw.sentBack.comments.length : 0
      const count =
        typeof raw.sentBack.count === 'number' && Number.isSafeInteger(raw.sentBack.count)
          ? raw.sentBack.count
          : 1
      const limit =
        typeof raw.sentBack.limit === 'number' && Number.isSafeInteger(raw.sentBack.limit)
          ? raw.sentBack.limit
          : 3
      sentBack = {
        stepId: sbStepId,
        roundId: sbRoundId,
        ...(sbNote !== undefined ? { note: sbNote } : {}),
        commentCount,
        by: sbBy,
        count,
        limit,
      }
    }
  }

  let stuck: WireRoundStuck | undefined
  if (raw.stuck && isRecord(raw.stuck)) {
    const reason =
      typeof raw.stuck.reason === 'string' && STUCK_REASONS.has(raw.stuck.reason as StuckReason)
        ? (raw.stuck.reason as StuckReason)
        : null
    if (reason) {
      const detail = sanitizeLine(raw.stuck.detail, MAX_DETAIL_CHARS)
      stuck = { reason, ...(detail !== undefined ? { detail } : {}) }
    }
  }

  let userInput: WireRoundUserInput | undefined
  if (raw.userInput && isRecord(raw.userInput)) {
    const at = sanitizeTimestamp(raw.userInput.at)
    if (at !== undefined) {
      const text = sanitizeMultiline(raw.userInput.text, MAX_DETAIL_CHARS)
      const choice = sanitizeLine(raw.userInput.choice, STEP_INPUT_CHOICE_CHARS)
      userInput = {
        ...(text !== undefined ? { text } : {}),
        ...(choice !== undefined ? { choice } : {}),
        at,
      }
    }
  }

  return {
    id,
    stepId,
    n,
    state,
    ...(pick?.agentId ? { agentId: pick.agentId } : {}),
    ...(pick?.model ? { model: pick.model } : {}),
    ...(pick?.effort ? { effort: pick.effort } : {}),
    ...(sessionId !== undefined ? { sessionId } : {}),
    ...(hostName !== undefined ? { hostName } : {}),
    ...(branch !== undefined ? { branch } : {}),
    queuedAt,
    ...(startedAt !== undefined ? { startedAt } : {}),
    ...(endedAt !== undefined ? { endedAt } : {}),
    ...(outcome !== undefined ? { outcome } : {}),
    ...(note !== undefined ? { note } : {}),
    ...(document !== undefined ? { document } : {}),
    ...(sentBack !== undefined ? { sentBack } : {}),
    ...(stuck !== undefined ? { stuck } : {}),
    asking: raw.asking === true,
    awaitingUser: raw.awaitingUser === true,
    pausedByCircuitBreaker: raw.pausedByCircuitBreaker === true,
    ...(userInput !== undefined ? { userInput } : {}),
  }
}

function projectNeed(raw: TaskNeed): WireTaskNeed | null {
  if (!isRecord(raw) || typeof raw.kind !== 'string') return null
  const stepId = sanitizeLine(raw.stepId, MAX_ID_CHARS)
  if (!stepId) return null
  switch (raw.kind) {
    case 'review':
    case 'person': {
      const roundId = sanitizeLine(raw.roundId, MAX_ID_CHARS)
      if (!roundId) return null
      return { kind: raw.kind, stepId, roundId }
    }
    case 'asking': {
      const roundId = sanitizeLine(raw.roundId, MAX_ID_CHARS)
      const sessionId = sanitizeLine(raw.sessionId, MAX_ID_CHARS)
      if (!roundId || !sessionId) return null
      const hostName = sanitizeLine(raw.hostName, STEP_HOST_CHARS)
      return {
        kind: 'asking',
        stepId,
        roundId,
        sessionId,
        ...(hostName !== undefined ? { hostName } : {}),
      }
    }
    case 'blocked': {
      if (!isRecord(raw.reason) || typeof raw.reason.kind !== 'string') return null
      const reason = raw.reason
      const reasonKind = reason.kind as BlockedReason['kind']
      const agentId = sanitizeAgentId('agentId' in reason ? reason.agentId : undefined)
      const resetsAt = sanitizeTimestamp('resetsAt' in reason ? reason.resetsAt : undefined)
      const why = sanitizeLine('why' in reason ? reason.why : undefined, 40)
      const host = sanitizeLine('host' in reason ? reason.host : undefined, STEP_HOST_CHARS)
      const conflict = sanitizeLine('conflict' in reason ? reason.conflict : undefined, 40)
      const missing =
        'missing' in reason && Array.isArray(reason.missing)
          ? reason.missing
              .map((m) => sanitizeLine(m, MAX_DISPLAY_CHARS))
              .filter((m): m is string => m !== undefined)
              .slice(0, MAX_MISSING_TOOLS)
          : undefined
      return {
        kind: 'blocked',
        stepId,
        reasonKind,
        ...(agentId !== undefined ? { agentId } : {}),
        ...(resetsAt !== undefined ? { resetsAt } : {}),
        ...(why !== undefined ? { why } : {}),
        ...(missing && missing.length > 0 ? { missing } : {}),
        ...(host !== undefined ? { host } : {}),
        ...(conflict !== undefined ? { conflict } : {}),
      }
    }
    case 'stuck': {
      const roundId = sanitizeLine(raw.roundId, MAX_ID_CHARS)
      const reason =
        typeof raw.reason === 'string' && STUCK_REASONS.has(raw.reason) ? raw.reason : null
      if (!roundId || !reason) return null
      const detail = sanitizeLine(raw.detail, MAX_DETAIL_CHARS)
      return {
        kind: 'stuck',
        stepId,
        roundId,
        reason,
        ...(detail !== undefined ? { detail } : {}),
      }
    }
    case 'end_merge': {
      const conflicts = Array.isArray(raw.conflicts)
        ? raw.conflicts
            .map((c) => sanitizeLine(c, MAX_DISPLAY_CHARS))
            .filter((c): c is string => c !== undefined)
            .slice(0, MAX_CONFLICTS)
        : []
      const error = sanitizeLine(raw.error, MAX_DETAIL_CHARS)
      return {
        kind: 'end_merge',
        stepId,
        conflicts,
        ...(error !== undefined ? { error } : {}),
      }
    }
    case 'circuit_breaker': {
      const reason =
        typeof raw.reason === 'string' && BREAKER_KINDS.has(raw.reason) ? raw.reason : null
      if (!reason) return null
      const rounds =
        typeof raw.rounds === 'number' && Number.isSafeInteger(raw.rounds) && raw.rounds >= 0
          ? raw.rounds
          : 0
      const elapsedMs =
        typeof raw.elapsedMs === 'number' &&
        Number.isSafeInteger(raw.elapsedMs) &&
        raw.elapsedMs >= 0
          ? raw.elapsedMs
          : 0
      const limit =
        typeof raw.limit === 'number' && Number.isSafeInteger(raw.limit) && raw.limit > 0
          ? raw.limit
          : 1
      return { kind: 'circuit_breaker', stepId, reason, rounds, elapsedMs, limit }
    }
    default:
      return null
  }
}

function projectDeliverable(raw: TaskDeliverable): WireTaskDeliverable | null {
  if (!isRecord(raw) || typeof raw.kind !== 'string') return null
  switch (raw.kind) {
    case 'pull_request': {
      const url = sanitizeUrlWithoutCredentials(raw.url)
      return url ? { kind: 'pull_request', url } : null
    }
    case 'document': {
      const artifactId = sanitizeLine(raw.artifactId, MAX_ID_CHARS)
      const title = sanitizeLine(raw.title, DELIVERABLE_TITLE_CHARS)
      const version =
        typeof raw.version === 'number' && Number.isSafeInteger(raw.version) && raw.version > 0
          ? raw.version
          : undefined
      return artifactId && title && version !== undefined
        ? { kind: 'document', artifactId, version, title }
        : null
    }
    case 'file': {
      const title = sanitizeLine(raw.title, DELIVERABLE_TITLE_CHARS)
      if (!title) return null
      const detail = sanitizeLine(raw.detail, DELIVERABLE_DETAIL_CHARS)
      return { kind: 'file', title, ...(detail !== undefined ? { detail } : {}) }
    }
    case 'link': {
      const title = sanitizeLine(raw.title, DELIVERABLE_TITLE_CHARS)
      const url = sanitizeUrlWithoutCredentials(raw.url)
      if (!title || !url) return null
      const detail = sanitizeLine(raw.detail, DELIVERABLE_DETAIL_CHARS)
      return { kind: 'link', title, url, ...(detail !== undefined ? { detail } : {}) }
    }
    default:
      return null
  }
}

function projectTaskView(
  raw: unknown,
  locale: string,
  resolveProjectPath?: ProjectPathResolver,
): WireTaskView | null {
  if (!isRecord(raw)) return null
  const summary = projectTaskSummary(raw, resolveProjectPath)
  if (!summary) return null
  const workflow = isRecord(raw.workflow) ? (raw.workflow as unknown as TaskView['workflow']) : null
  if (!workflow || !Array.isArray(workflow.steps)) return null

  const wfText = workflowText(workflow, locale)
  const localizedWfName = sanitizeLine(wfText.name, WORKFLOW_NAME_CHARS)
  const localizedShort = sanitizeLine(
    workflowShortName(workflow, locale),
    WORKFLOW_SHORT_NAME_CHARS,
  )
  if (localizedWfName) summary.workflowName = localizedWfName
  if (localizedShort) summary.workflowShortName = localizedShort

  const workflowSteps: WireWorkflowStep[] = []
  for (const step of workflow.steps.slice(0, MAX_WORKFLOW_STEPS)) {
    const projected = projectWorkflowStep(step, workflow, locale)
    if (projected) workflowSteps.push(projected)
  }

  // Keep localized step names aligned between summary steps and workflowSteps.
  const stepNameById = new Map(workflowSteps.map((s) => [s.id, s.name]))
  for (const step of summary.steps) {
    const localized = stepNameById.get(step.id)
    if (localized) step.name = localized
  }

  const pins: Record<string, WireStepPick> = {}
  if (isRecord(raw.pins)) {
    for (const [stepId, pick] of Object.entries(raw.pins)) {
      const cleanStepId = sanitizeLine(stepId, MAX_ID_CHARS)
      const cleanPick = projectStepPick(pick)
      if (cleanStepId && cleanPick) pins[cleanStepId] = cleanPick
    }
  }

  const notes: WireTaskNote[] = []
  if (Array.isArray(raw.notes)) {
    for (const entry of raw.notes.slice(-MAX_TASK_NOTES)) {
      if (!isRecord(entry)) continue
      const at = sanitizeTimestamp(entry.at)
      const text = sanitizeMultiline(entry.text, MAX_DETAIL_CHARS)
      if (at !== undefined && text) notes.push({ at, text })
    }
  }

  const rounds: WireRoundView[] = []
  if (Array.isArray(raw.rounds)) {
    for (const round of raw.rounds.slice(-MAX_ROUNDS)) {
      const projected = projectRound(round as RoundView)
      if (projected) rounds.push(projected)
    }
  }

  const waiting: WireWaitingStep[] = []
  if (Array.isArray(raw.waiting)) {
    for (const entry of raw.waiting.slice(0, MAX_WORKFLOW_STEPS)) {
      if (!isRecord(entry)) continue
      const stepId = sanitizeLine(entry.stepId, MAX_ID_CHARS)
      const since = sanitizeTimestamp(entry.since)
      if (!stepId || since === undefined) continue
      const blockedKind =
        isRecord(entry.blocked) && typeof entry.blocked.kind === 'string'
          ? sanitizeLine(entry.blocked.kind, 40)
          : undefined
      waiting.push({ stepId, since, ...(blockedKind !== undefined ? { blockedKind } : {}) })
    }
  }

  const needs: WireTaskNeed[] = []
  if (Array.isArray(raw.needs)) {
    for (const need of raw.needs.slice(0, MAX_NEEDS)) {
      const projected = projectNeed(need as TaskNeed)
      if (projected) needs.push(projected)
    }
  }

  const deliverables: WireTaskDeliverable[] = []
  if (Array.isArray(raw.deliverables)) {
    for (const item of raw.deliverables.slice(0, MAX_DELIVERABLES)) {
      const projected = projectDeliverable(item as TaskDeliverable)
      if (projected) deliverables.push(projected)
    }
  }

  const text = sanitizeMultiline(raw.text, MAX_PROMPT_PREVIEW_CHARS) ?? ''
  const circuitBreakerTripped =
    isRecord(raw.circuitBreaker) &&
    raw.circuitBreaker.tripped !== null &&
    raw.circuitBreaker.tripped !== undefined
  const workflowHash =
    typeof raw.workflowHash === 'string' && WORKFLOW_HASH_RE.test(raw.workflowHash)
      ? raw.workflowHash
      : undefined
  const workflowDescription =
    sanitizeMultiline(wfText.description, MAX_DETAIL_CHARS) ??
    sanitizeLine(wfText.when, MAX_DETAIL_CHARS)
  const saveEligible =
    summary.status === 'done' &&
    DRAFT_WORKFLOW_ID_RE.test(summary.workflowId) &&
    workflowHash !== undefined &&
    workflowSteps.length > 0 &&
    summary.workflowName.trim().length > 0

  return {
    ...summary,
    text,
    workflowSteps,
    pins,
    notes,
    rounds,
    waiting,
    needs,
    deliverables,
    circuitBreakerTripped,
    saveWorkflow: {
      eligible: saveEligible,
      ...(workflowHash !== undefined ? { workflowHash } : {}),
      ...(workflowDescription !== undefined ? { workflowDescription } : {}),
    },
  }
}

function projectSavedWorkflowRef(raw: unknown): WireSavedWorkflowRef | null {
  if (!isRecord(raw)) return null
  const id = sanitizeLine(raw.id, WORKFLOW_ID_CHARS)
  const name = sanitizeLine(raw.name, WORKFLOW_NAME_CHARS)
  const approval =
    typeof raw.approval === 'string' && WORKFLOW_APPROVALS.has(raw.approval) ? raw.approval : null
  const hash = typeof raw.hash === 'string' && WORKFLOW_HASH_RE.test(raw.hash) ? raw.hash : null
  if (!id || !name || !approval || !hash) return null
  const hasWorkflow = isRecord(raw.workflow)
  const noProblems = Array.isArray(raw.problems) && raw.problems.length === 0
  const enabled = raw.enabled !== false
  const usable =
    enabled && hasWorkflow && noProblems && (approval === 'approved' || approval === 'official')
  return { id, name, approval, hash, usable }
}

function projectTaskSession(raw: unknown): WireTaskSession | null {
  if (!isRecord(raw)) return null
  const id = sanitizeLine(raw.id, MAX_ID_CHARS)
  const agentId = sanitizeAgentId(raw.agentId)
  const status =
    typeof raw.status === 'string' && SESSION_STATUSES.has(raw.status) ? raw.status : null
  const updatedAt = sanitizeTimestamp(raw.updatedAt)
  if (!id || !agentId || !status || updatedAt === undefined) return null
  const title = sanitizeLine(raw.title, MAX_DISPLAY_CHARS)
  const permissionCount =
    typeof raw.permissionCount === 'number' &&
    Number.isSafeInteger(raw.permissionCount) &&
    raw.permissionCount >= 0
      ? raw.permissionCount
      : 0
  const taskRef = isRecord(raw.task) ? raw.task : null
  const stepId = taskRef ? sanitizeLine(taskRef.stepId, MAX_ID_CHARS) : undefined
  const roundId = taskRef ? sanitizeLine(taskRef.roundId, MAX_ID_CHARS) : undefined
  return {
    id,
    agentId,
    ...(title !== undefined ? { title } : {}),
    status,
    permissionCount,
    updatedAt,
    ...(stepId !== undefined ? { stepId } : {}),
    ...(roundId !== undefined ? { roundId } : {}),
  }
}

function buildKnownTaskView(view: WireTaskView): KnownTaskView {
  const steps = new Map<string, KnownStepMeta>()
  for (const step of view.workflowSteps) {
    steps.set(step.id, {
      id: step.id,
      by: step.by,
      mode: step.mode,
      outcomes: step.outcomes.map((o) => o.name),
      inputRequired: step.input?.required === true,
      inputChoices: step.input?.choices ?? null,
    })
  }
  return {
    id: view.id,
    status: view.status,
    circuitBreakerTripped: view.circuitBreakerTripped,
    saveEligible: view.saveWorkflow.eligible,
    ...(view.saveWorkflow.workflowHash !== undefined
      ? { workflowHash: view.saveWorkflow.workflowHash }
      : {}),
    ...(view.saveWorkflow.saved !== undefined ? { savedWorkflow: view.saveWorkflow.saved } : {}),
    steps,
    rounds: view.rounds.map((r) => ({
      id: r.id,
      stepId: r.stepId,
      n: r.n,
      state: r.state,
      asking: r.asking,
      ...(r.stuck ? { stuckReason: r.stuck.reason } : {}),
    })),
    needs: view.needs,
  }
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (error instanceof PortRequestError) {
    if (error.code === 'conflict') return 'conflict'
    return toSafeErrorCode(error, fallback)
  }
  return toSafeErrorCode(error, fallback)
}

export class TasksService {
  private closing = false
  private revision = 0
  private readonly knownSummaries = new Map<string, WireTaskSummary>()
  private readonly knownViews = new Map<string, KnownTaskView>()
  private readonly knownSavedWorkflows = new Map<string, WireSavedWorkflowRef>()

  constructor(private readonly ctx: ServiceContext) {}

  private nextRevision(): number {
    this.revision += 1
    return this.revision
  }

  private authorizedProjectPath = (rawPath: unknown): string | undefined => {
    if (typeof rawPath !== 'string' || !rawPath.trim()) return undefined
    if (this.ctx.projectDirectory) {
      const known = this.ctx.projectDirectory.get(rawPath)
      return known && known.archivedAt == null ? known.path : undefined
    }
    if (typeof this.ctx.project === 'function') {
      try {
        return this.ctx.project(rawPath)
      } catch {
        return undefined
      }
    }
    return undefined
  }

  private rememberView(raw: unknown): WireTaskView {
    const projected = projectTaskView(raw, this.ctx.locale(), this.authorizedProjectPath)
    if (!projected) throw new PreviewError('request_failed')
    const hash = projected.saveWorkflow.workflowHash
    if (hash) {
      const cached = this.knownSavedWorkflows.get(hash)
      if (cached) projected.saveWorkflow.saved = cached
    }
    this.knownSummaries.set(projected.id, projected)
    this.knownViews.set(projected.id, buildKnownTaskView(projected))
    return projected
  }

  private findSavedInLibrary(
    rawEntries: unknown,
    hash: string,
    expectedId?: string,
  ): WireSavedWorkflowRef | null {
    if (!Array.isArray(rawEntries)) throw new PreviewError('request_failed')
    for (const raw of rawEntries) {
      const ref = projectSavedWorkflowRef(raw)
      if (!ref || ref.hash !== hash) continue
      if (expectedId !== undefined && ref.id !== expectedId) continue
      return ref
    }
    return null
  }

  private requireKnownView(taskId: string): KnownTaskView {
    const known = this.knownViews.get(taskId)
    if (!known) throw new PreviewError('not_found')
    return known
  }

  private requireLatestRound(
    known: KnownTaskView,
    stepId: string,
    roundId: string,
    expectedState: RoundState,
  ): KnownRoundMeta {
    if (known.status !== 'running' || known.circuitBreakerTripped) {
      throw new PreviewError('conflict')
    }
    const stepRounds = known.rounds.filter((r) => r.stepId === stepId)
    const latest = stepRounds[stepRounds.length - 1]
    if (!latest || latest.id !== roundId || latest.state !== expectedState) {
      throw new PreviewError('conflict')
    }
    return latest
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    const req = parseRequest(data)

    try {
      switch (req.action) {
        case 'list': {
          const rawList = await this.ctx.port.request('tasks.list', undefined)
          if (!Array.isArray(rawList)) throw new PreviewError('request_failed')
          const tasks: WireTaskSummary[] = []
          const nextIds = new Set<string>()
          for (const raw of rawList) {
            const projected = projectTaskSummary(raw, this.authorizedProjectPath)
            if (!projected) continue
            tasks.push(projected)
            nextIds.add(projected.id)
            this.knownSummaries.set(projected.id, projected)
          }
          for (const id of [...this.knownSummaries.keys()]) {
            if (!nextIds.has(id)) {
              this.knownSummaries.delete(id)
              this.knownViews.delete(id)
            }
          }
          const result: WireTasksListResult = {
            action: 'list',
            revision: this.nextRevision(),
            tasks,
          }
          return result
        }

        case 'get': {
          const raw = await this.ctx.port.request('tasks.get', { taskId: req.taskId })
          const task = this.rememberView(raw)
          const hash = task.saveWorkflow.workflowHash
          if (task.saveWorkflow.eligible && hash) {
            try {
              const library = await this.ctx.port.request('workflows.list', undefined)
              const existing = this.findSavedInLibrary(library, hash)
              if (existing) {
                this.knownSavedWorkflows.set(hash, existing)
                task.saveWorkflow.saved = existing
              } else {
                this.knownSavedWorkflows.delete(hash)
                delete task.saveWorkflow.saved
              }
              this.knownViews.set(task.id, buildKnownTaskView(task))
            } catch {
              // Keep task detail readable; saveWorkflow itself performs authoritative checks.
            }
          }
          const result: WireTaskResult = {
            action: 'get',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'review': {
          const known = this.requireKnownView(req.taskId)
          this.requireLatestRound(known, req.stepId, req.roundId, 'reviewing')
          const raw = await this.ctx.port.request('tasks.review', {
            taskId: req.taskId,
            roundId: req.roundId,
            approve: req.approve,
            ...(!req.approve && req.note ? { note: req.note } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'review',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'answer': {
          const known = this.requireKnownView(req.taskId)
          this.requireLatestRound(known, req.stepId, req.roundId, 'person')
          const step = known.steps.get(req.stepId)
          if (!step || !step.outcomes.includes(req.outcome)) {
            throw new PreviewError('invalid_request')
          }
          const raw = await this.ctx.port.request('tasks.answer', {
            taskId: req.taskId,
            roundId: req.roundId,
            outcome: req.outcome,
            ...(req.note ? { note: req.note } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'answer',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'triggerInput': {
          const known = this.requireKnownView(req.taskId)
          this.requireLatestRound(known, req.stepId, req.roundId, 'person')
          const step = known.steps.get(req.stepId)
          if (!step) throw new PreviewError('conflict')
          if (
            step.inputChoices &&
            req.choice !== undefined &&
            !step.inputChoices.includes(req.choice)
          ) {
            throw new PreviewError('invalid_request')
          }
          if (step.inputRequired && !req.text && !req.choice) {
            throw new PreviewError('empty_text')
          }
          if (req.outcome !== undefined && !step.outcomes.includes(req.outcome)) {
            throw new PreviewError('invalid_request')
          }
          const resolvedOutcome =
            req.outcome ??
            (req.choice && step.outcomes.includes(req.choice)
              ? req.choice
              : step.outcomes.length === 1
                ? step.outcomes[0]
                : undefined)
          if (!resolvedOutcome) throw new PreviewError('invalid_request')

          const raw = await this.ctx.port.request('tasks.triggerInput', {
            taskId: req.taskId,
            stepId: req.stepId,
            roundId: req.roundId,
            ...(req.text !== undefined ? { text: req.text } : {}),
            ...(req.choice !== undefined ? { choice: req.choice } : {}),
            outcome: resolvedOutcome,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'triggerInput',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'retry': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          if (!known.steps.has(req.stepId)) throw new PreviewError('not_found')
          const stepNeeds = known.needs.filter((n) => n.stepId === req.stepId)
          const stuckNeed = stepNeeds.find((n) => n.kind === 'stuck')
          const blockedNeed = stepNeeds.find((n) => n.kind === 'blocked')
          const mergeNeed = stepNeeds.find((n) => n.kind === 'end_merge')
          if (!stuckNeed && !blockedNeed && !mergeNeed) {
            throw new PreviewError('conflict')
          }
          if (stuckNeed) {
            // Never bypass send-back limits through retry, and require exact round binding.
            if (stuckNeed.reason === 'send_back_limit') {
              throw new PreviewError('operation_restricted')
            }
            if (!req.roundId || req.roundId !== stuckNeed.roundId) {
              throw new PreviewError('conflict')
            }
            const stepRounds = known.rounds.filter((r) => r.stepId === req.stepId)
            const latest = stepRounds[stepRounds.length - 1]
            if (!latest || latest.id !== stuckNeed.roundId) {
              throw new PreviewError('conflict')
            }
          } else if (req.roundId !== undefined) {
            const stepRounds = known.rounds.filter((r) => r.stepId === req.stepId)
            const latest = stepRounds[stepRounds.length - 1]
            if (!latest || latest.id !== req.roundId) {
              throw new PreviewError('conflict')
            }
          }
          const raw = await this.ctx.port.request('tasks.retry', {
            taskId: req.taskId,
            stepId: req.stepId,
            ...(req.note ? { note: req.note } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'retry',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'cancel': {
          const known = this.knownViews.get(req.taskId) ?? this.knownSummaries.get(req.taskId)
          if (!known) throw new PreviewError('not_found')
          if (known.status !== 'running') throw new PreviewError('conflict')
          const raw = await this.ctx.port.request('tasks.cancel', { taskId: req.taskId })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'cancel',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'pin': {
          const known = this.requireKnownView(req.taskId)
          const step = known.steps.get(req.stepId)
          if (!step) throw new PreviewError('not_found')
          if (step.by !== 'agent') throw new PreviewError('conflict')
          const pick: StepPick | null = req.pick
            ? {
                agentId: req.pick.agentId as StepPick['agentId'],
                model: req.pick.model ?? null,
                effort: req.pick.effort ?? null,
              }
            : null
          const raw = await this.ctx.port.request('tasks.pin', {
            taskId: req.taskId,
            stepId: req.stepId,
            pick,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'pin',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'note': {
          const known = this.knownViews.get(req.taskId) ?? this.knownSummaries.get(req.taskId)
          if (!known) throw new PreviewError('not_found')
          if (known.status !== 'running') throw new PreviewError('conflict')
          const raw = await this.ctx.port.request('tasks.note', {
            taskId: req.taskId,
            text: req.text,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'note',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'update': {
          const known = this.knownViews.get(req.taskId) ?? this.knownSummaries.get(req.taskId)
          if (!known) throw new PreviewError('not_found')
          const raw = await this.ctx.port.request('tasks.update', {
            taskId: req.taskId,
            ...(req.pinned !== undefined ? { pinned: req.pinned } : {}),
            ...(req.unread !== undefined ? { unread: req.unread } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'update',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'completeStep': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          const step = known.steps.get(req.stepId)
          if (!step) throw new PreviewError('not_found')
          if (step.mode !== 'collab') throw new PreviewError('conflict')
          const stepRounds = known.rounds.filter((r) => r.stepId === req.stepId)
          const latest = stepRounds[stepRounds.length - 1]
          if (!latest || latest.id !== req.roundId || !LIVE_ROUND_STATES.has(latest.state)) {
            throw new PreviewError('conflict')
          }
          if (req.outcome !== undefined && !step.outcomes.includes(req.outcome)) {
            throw new PreviewError('invalid_request')
          }
          const resolvedOutcome =
            req.outcome ?? (step.outcomes.length === 1 ? step.outcomes[0] : undefined)
          if (!resolvedOutcome) throw new PreviewError('invalid_request')
          const raw = await this.ctx.port.request('tasks.completeStep', {
            taskId: req.taskId,
            stepId: req.stepId,
            roundId: req.roundId,
            outcome: resolvedOutcome,
            ...(req.note !== undefined ? { note: req.note } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'completeStep',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'retriggerStep': {
          const known = this.requireKnownView(req.taskId)
          if (known.circuitBreakerTripped) throw new PreviewError('conflict')
          const step = known.steps.get(req.stepId)
          if (!step) throw new PreviewError('not_found')
          const stepRounds = known.rounds.filter((r) => r.stepId === req.stepId)
          const latest = stepRounds[stepRounds.length - 1]
          const currentRoundId = latest?.id ?? null
          if (req.expectedRoundId !== currentRoundId) {
            throw new PreviewError('conflict')
          }
          if (step.by === 'you') {
            if (
              step.inputChoices &&
              req.choice !== undefined &&
              !step.inputChoices.includes(req.choice)
            ) {
              throw new PreviewError('invalid_request')
            }
            if (req.outcome !== undefined && !step.outcomes.includes(req.outcome)) {
              throw new PreviewError('invalid_request')
            }
            if (step.inputRequired && !req.text && !req.choice) {
              throw new PreviewError('empty_text')
            }
          } else if (!req.text) {
            throw new PreviewError('empty_text')
          }
          const raw = await this.ctx.port.request('tasks.retriggerStep', {
            taskId: req.taskId,
            stepId: req.stepId,
            ...(req.text !== undefined ? { text: req.text } : {}),
            ...(req.choice !== undefined ? { choice: req.choice } : {}),
            ...(req.outcome !== undefined ? { outcome: req.outcome } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'retriggerStep',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'clearAsking': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          const stepRounds = known.rounds.filter((r) => r.stepId === req.stepId)
          const latest = stepRounds[stepRounds.length - 1]
          const hasAskingNeed = known.needs.some(
            (n) => n.kind === 'asking' && n.stepId === req.stepId && n.roundId === req.roundId,
          )
          if (!latest || latest.id !== req.roundId || (!latest.asking && !hasAskingNeed)) {
            throw new PreviewError('conflict')
          }
          const raw = await this.ctx.port.request('tasks.clearAsking', {
            taskId: req.taskId,
            roundId: req.roundId,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'clearAsking',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'reopenRound': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          const stepRounds = known.rounds.filter((r) => r.stepId === req.stepId)
          const latest = stepRounds[stepRounds.length - 1]
          if (!latest || latest.id !== req.roundId || !REOPEN_ROUND_STATES.has(latest.state)) {
            throw new PreviewError('conflict')
          }
          if (latest.state === 'stuck' && latest.stuckReason === 'send_back_limit') {
            throw new PreviewError('operation_restricted')
          }
          const raw = await this.ctx.port.request('tasks.reopenRound', {
            taskId: req.taskId,
            roundId: req.roundId,
            ...(req.note !== undefined ? { note: req.note } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'reopenRound',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'sessions': {
          const known = this.knownViews.get(req.taskId) ?? this.knownSummaries.get(req.taskId)
          if (!known) throw new PreviewError('not_found')
          const rawList = await this.ctx.port.request('tasks.sessions', { taskId: req.taskId })
          if (!Array.isArray(rawList)) throw new PreviewError('request_failed')
          const sessions: WireTaskSession[] = []
          for (const raw of rawList) {
            const projected = projectTaskSession(raw)
            if (projected) sessions.push(projected)
          }
          const result: WireTaskSessionsResult = {
            action: 'sessions',
            revision: this.nextRevision(),
            taskId: req.taskId,
            sessions,
          }
          return result
        }

        case 'saveWorkflow': {
          const known = this.requireKnownView(req.taskId)
          if (
            known.status !== 'done' ||
            !known.saveEligible ||
            known.workflowHash !== req.expectedWorkflowHash ||
            known.savedWorkflow !== undefined
          ) {
            throw new PreviewError('conflict')
          }

          // Re-read task and workflow library from host to prevent drift or duplicate saves.
          const latestRaw = await this.ctx.port.request('tasks.get', { taskId: req.taskId })
          const latestTask = this.rememberView(latestRaw)
          if (
            latestTask.status !== 'done' ||
            !latestTask.saveWorkflow.eligible ||
            latestTask.workflowSteps.length === 0 ||
            latestTask.saveWorkflow.workflowHash !== req.expectedWorkflowHash
          ) {
            throw new PreviewError('conflict')
          }

          const beforeLibrary = await this.ctx.port.request('workflows.list', undefined)
          const duplicate = this.findSavedInLibrary(beforeLibrary, req.expectedWorkflowHash)
          if (duplicate) {
            this.knownSavedWorkflows.set(req.expectedWorkflowHash, duplicate)
            latestTask.saveWorkflow.saved = duplicate
            this.knownViews.set(latestTask.id, buildKnownTaskView(latestTask))
            throw new PreviewError('conflict')
          }

          const rawSaved = await this.ctx.port.request('tasks.saveWorkflow', {
            taskId: req.taskId,
          })
          const savedRef = projectSavedWorkflowRef(rawSaved)
          if (!savedRef || savedRef.hash !== req.expectedWorkflowHash) {
            throw new PreviewError('request_failed')
          }

          // Read back from host library to confirm the saved workflow persisted with exact hash.
          const afterLibrary = await this.ctx.port.request('workflows.list', undefined)
          const verified = this.findSavedInLibrary(
            afterLibrary,
            req.expectedWorkflowHash,
            savedRef.id,
          )
          if (!verified) {
            throw new PreviewError('request_failed')
          }

          this.knownSavedWorkflows.set(req.expectedWorkflowHash, verified)
          latestTask.saveWorkflow.saved = verified
          this.knownViews.set(latestTask.id, buildKnownTaskView(latestTask))
          const result: WireSaveWorkflowResult = {
            action: 'saveWorkflow',
            revision: this.nextRevision(),
            task: latestTask,
            workflow: verified,
          }
          return result
        }
      }
    } catch (error) {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'workflows.changed') {
      this.knownSavedWorkflows.clear()
      return
    }
    if (event.type === 'task.changed') {
      const projected = projectTaskView(event.task, this.ctx.locale(), this.authorizedProjectPath)
      if (!projected) return
      const hash = projected.saveWorkflow.workflowHash
      if (hash) {
        const cached = this.knownSavedWorkflows.get(hash)
        if (cached) projected.saveWorkflow.saved = cached
      }
      this.knownSummaries.set(projected.id, projected)
      this.knownViews.set(projected.id, buildKnownTaskView(projected))
      const payload: WireTaskChangedEvent = {
        event: 'changed',
        revision: this.nextRevision(),
        task: projected,
      }
      this.ctx.emit(0, payload)
      return
    }
    if (event.type === 'task.removed') {
      const taskId = sanitizeLine(event.taskId, MAX_ID_CHARS)
      if (!taskId) return
      this.knownSummaries.delete(taskId)
      this.knownViews.delete(taskId)
      const payload: WireTaskRemovedEvent = {
        event: 'removed',
        revision: this.nextRevision(),
        taskId,
      }
      this.ctx.emit(0, payload)
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.knownSummaries.clear()
    this.knownViews.clear()
    this.knownSavedWorkflows.clear()
  }
}
