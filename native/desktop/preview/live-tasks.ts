// Live tasks service for GPUI --live mode. Connects real `tasks.*` host methods with
// strict parameter validation, current round/step ownership guards, full upstream recovery
// actions (runLocal, extendSendBackLimit, extendCircuitBreaker, ignorePlanLimits, setAutoPool,
// allowSharedReview, delete, publishWorkflow, checkRoles), and credential-free projection.
import { randomUUID } from 'node:crypto'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { resolveTaskStepSendMode } from '@shared/task-workbench'
import { isWorkflowPermissionMode, type WorkflowPermissionMode } from '@shared/permission-modes'
import { PortRequestError } from '@shared/port-rpc'
import {
  AUTO_MODEL_ID_CHARS,
  canRunWorkflowSteps,
  DELIVERABLE_DETAIL_CHARS,
  DELIVERABLE_TITLE_CHARS,
  DELIVERABLE_URL_CHARS,
  isStepInputAttachment,
  MAX_AUTO_MODEL_POOL,
  MAX_STEP_INPUT_ATTACHMENTS,
  MAX_STEP_INPUT_CHOICES,
  MAX_TASK_NOTES,
  MAX_WORKFLOW_DURATION_MINUTES,
  MAX_WORKFLOW_ROUNDS,
  MAX_WORKFLOW_STEPS,
  outcomeName,
  QUESTION_CHARS,
  STEP_HOST_CHARS,
  STEP_INPUT_CHOICE_CHARS,
  STEP_INPUT_PLACEHOLDER_CHARS,
  stepModeOf,
  stepName,
  stepPrefixOf,
  TASK_NOTE_CHARS,
  TASK_TEXT_CHARS,
  TASK_TITLE_CHARS,
  TOOL_NAME,
  WORKFLOW_FILE_BYTES,
  WORKFLOW_ID_CHARS,
  WORKFLOW_NAME_CHARS,
  WORKFLOW_SHORT_NAME_CHARS,
  workflowShortName,
  workflowText,
  type AutoModelCandidate,
  type BlockedReason,
  type CircuitBreakerKind,
  type HandIn,
  type RoleCheck,
  type RoundState,
  type RoundView,
  type StepBy,
  type StepInputAttachment,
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
const MAX_POOL_ISSUES = 20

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

const WORKFLOW_ID_RE = /^[a-z0-9][a-z0-9-]{0,63}$/
const WORKFLOW_HASH_RE = /^[0-9a-f]{64}$/
const DRAFT_WORKFLOW_ID_RE = /^draft:[a-z2-7]{12}$/
const WORKFLOW_APPROVALS = new Set(['approved', 'pending', 'changed', 'official'])

const LIST_KEYS = new Set(['action'])
const GET_KEYS = new Set(['action', 'taskId'])
const OVERVIEW_STEP_KEYS = new Set(['action', 'taskId', 'stepId', 'mode', 'roundId', 'text'])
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
  'attachments',
])
const RETRY_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'note'])
const CANCEL_KEYS = new Set(['action', 'taskId', 'confirmed'])
const DELETE_KEYS = new Set(['action', 'taskId', 'confirmed'])
const PIN_KEYS = new Set(['action', 'taskId', 'stepId', 'pick'])
const PIN_PICK_KEYS = new Set([
  'agentId',
  'model',
  'effort',
  'fast',
  'host',
  'project',
  'permissionMode',
])
const NOTE_KEYS = new Set(['action', 'taskId', 'text'])
const UPDATE_KEYS = new Set([
  'action',
  'taskId',
  'title',
  'pinned',
  'archived',
  'unread',
  'permissionMode',
])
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
  'attachments',
  'confirmed',
])
const CLEAR_ASKING_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'confirmed'])
const REOPEN_ROUND_KEYS = new Set(['action', 'taskId', 'stepId', 'roundId', 'note', 'confirmed'])
const RUN_LOCAL_KEYS = new Set(['action', 'taskId', 'stepId'])
const EXTEND_SEND_BACK_KEYS = new Set(['action', 'taskId', 'stepId'])
const EXTEND_CIRCUIT_BREAKER_KEYS = new Set([
  'action',
  'taskId',
  'addRounds',
  'addDurationMinutes',
  'unlimited',
  'note',
])
const IGNORE_PLAN_LIMITS_KEYS = new Set(['action', 'taskId', 'stepId', 'note'])
const SET_AUTO_POOL_KEYS = new Set(['action', 'taskId', 'pool'])
const ALLOW_SHARED_REVIEW_KEYS = new Set(['action', 'taskId', 'stepId'])
const SESSIONS_KEYS = new Set(['action', 'taskId'])
const READ_STEP_SESSION_KEYS = new Set(['action', 'taskId', 'sessionId'])
const PROMPT_STEP_SESSION_KEYS = new Set(['action', 'taskId', 'sessionId', 'text'])
const CANCEL_STEP_SESSION_KEYS = new Set(['action', 'taskId', 'sessionId'])
const SAVE_WORKFLOW_KEYS = new Set(['action', 'taskId', 'expectedWorkflowHash', 'confirmed'])
const PUBLISH_WORKFLOW_KEYS = new Set(['action', 'taskId'])
const CHECK_ROLES_KEYS = new Set([
  'action',
  'workflowId',
  'text',
  'pins',
  'stepOverrides',
  'stepRoles',
])

type ParsedRequest =
  | { action: 'list' }
  | { action: 'get'; taskId: string }
  | { action: 'overviewDetail'; taskId: string }
  | {
      action: 'overviewStep'
      taskId: string
      stepId: string
      mode: 'queue' | 'retrigger'
      roundId: string | null
      text: string
    }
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
      roundId?: string
      text?: string
      choice?: string
      outcome?: string
      attachments?: StepInputAttachment[]
    }
  | {
      action: 'retry'
      taskId: string
      stepId: string
      roundId?: string
      note?: string
    }
  | { action: 'cancel'; taskId: string; confirmed: true }
  | { action: 'delete'; taskId: string; confirmed: true }
  | { action: 'pin'; taskId: string; stepId: string; pick: WireStepPick | null }
  | { action: 'note'; taskId: string; text: string }
  | {
      action: 'update'
      taskId: string
      title?: string
      pinned?: boolean
      archived?: boolean
      unread?: boolean
      permissionMode?: WorkflowPermissionMode
    }
  | {
      action: 'completeStep'
      taskId: string
      stepId: string
      roundId?: string
      outcome?: string
      note?: string
    }
  | {
      action: 'retriggerStep'
      taskId: string
      stepId: string
      expectedRoundId?: string | null
      text?: string
      choice?: string
      outcome?: string
      attachments?: StepInputAttachment[]
    }
  | { action: 'clearAsking'; taskId: string; stepId: string; roundId: string }
  | {
      action: 'reopenRound'
      taskId: string
      stepId: string
      roundId: string
      note?: string
    }
  | { action: 'runLocal'; taskId: string; stepId: string }
  | { action: 'extendSendBackLimit'; taskId: string; stepId: string }
  | {
      action: 'extendCircuitBreaker'
      taskId: string
      addRounds?: number
      addDurationMinutes?: number
      unlimited?: boolean
      note?: string
    }
  | { action: 'ignorePlanLimits'; taskId: string; stepId?: string; note?: string }
  | { action: 'setAutoPool'; taskId: string; pool: AutoModelCandidate[] | null }
  | { action: 'allowSharedReview'; taskId: string; stepId: string }
  | { action: 'sessions'; taskId: string }
  | { action: 'readStepSession'; taskId: string; sessionId: string }
  | { action: 'promptStepSession'; taskId: string; sessionId: string; text: string }
  | { action: 'cancelStepSession'; taskId: string; sessionId: string }
  | {
      action: 'saveWorkflow'
      taskId: string
      expectedWorkflowHash?: string
    }
  | { action: 'publishWorkflow'; taskId: string }
  | {
      action: 'checkRoles'
      workflowId?: string
      text?: string
      pins?: Record<string, StepPick>
      stepOverrides?: Record<string, StepPick>
      stepRoles?: Record<string, string | null>
    }

export interface WireStepPick {
  agentId: string
  model?: string | null
  effort?: string | null
  fast?: boolean
  host?: string | null
  project?: string | null
  permissionMode?: WorkflowPermissionMode | null
}

export interface WireTaskStepSummary {
  id: string
  name: string
  displayName?: string
  roundSessionIds?: string[]
  roundStartedAt?: number
  prefix?: string
  mode?: StepMode
  state: StepState
  question?: string
  rounds: number
  agentId?: string
  sessionId?: string
  startedAt?: number
  endedAt?: number
}

export interface WireSummaryEdge {
  from: string
  outcome: string
  label?: string
  to: string[]
  end?: TaskEnd
  back?: boolean
  taken?: number
  limit?: number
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
  archivedAt?: number
  unread: boolean
  manualUnread?: boolean
  fromSessionId?: string
  createdAt: number
  updatedAt: number
  endedAt?: number
  steps: WireTaskStepSummary[]
  edges?: WireSummaryEdge[]
  sendBackLimit?: number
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
  question?: string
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

export interface WirePoolIssue {
  agentId: string
  model?: string
  why: string
  resetsAt?: number
}

export type WireTaskNeed =
  | { kind: 'review'; stepId: string; roundId: string }
  | { kind: 'person'; stepId: string; roundId: string }
  | {
      kind: 'asking'
      stepId: string
      roundId: string
      sessionId: string
      hostName?: string
      question?: string
    }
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
      issues?: WirePoolIssue[]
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
      maxRounds?: number | null
      maxDurationMinutes?: number | null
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
  canPublish: boolean
  workflowHash?: string
  workflowDescription?: string
  saved?: WireSavedWorkflowRef
}

export interface WireCircuitBreakerState {
  maxRounds: number | null
  maxDurationMinutes: number | null
  tripped: {
    kind: CircuitBreakerKind
    at: number
    rounds: number
    elapsedMs: number
    limit: number
  } | null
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
  permissionLevel?: WorkflowPermissionMode | null
  permissionMode?: string | null
  autoPool?: AutoModelCandidate[] | null
  autoPoolSource?: string | null
  circuitBreaker?: WireCircuitBreakerState | null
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

export interface WireStepSessionMessage {
  id: string
  role: 'user' | 'kettu' | 'assistant' | 'thought' | 'tool' | 'notice'
  text: string
  toolName?: string
  streaming?: boolean
  pending?: boolean
  at?: number
}

export interface WireStepSessionResult {
  action: 'readStepSession' | 'promptStepSession'
  revision: number
  taskId: string
  sessionId: string
  title: string
  status: string
  archived: boolean
  totalEntries: number
  entries: WireStepSessionMessage[]
}

export interface WireCancelStepSessionResult {
  action: 'cancelStepSession'
  revision: number
  taskId: string
  sessionId: string
}

export interface WireSaveWorkflowResult {
  action: 'saveWorkflow'
  revision: number
  task: WireTaskView
  workflow: WireSavedWorkflowRef
}

export interface WireDeleteTaskResult {
  action: 'delete'
  revision: number
  taskId: string
}

export interface WirePublishWorkflowResult {
  action: 'publishWorkflow'
  revision: number
  taskId: string
}

export interface WireRoleCheckStep {
  id: string
  hostId: string | null
  host: string | null
}

export interface WireRoleCheckResult {
  action: 'checkRoles'
  missing: {
    role: string
    steps: WireRoleCheckStep[]
    roles: { ref: string; title: string }[]
    sameNameAgent: string | null
  }[]
  unchecked: {
    host: string | null
    why: 'offline' | 'unsupported' | 'failed'
    steps: WireRoleCheckStep[]
  }[]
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
    | 'runLocal'
    | 'extendSendBackLimit'
    | 'extendCircuitBreaker'
    | 'ignorePlanLimits'
    | 'setAutoPool'
    | 'allowSharedReview'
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
  sessionId?: string
  stuckReason?: StuckReason
}

interface KnownTaskView {
  id: string
  status: TaskStatus
  circuitBreakerTripped: boolean
  saveEligible: boolean
  canPublish: boolean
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

function parseOptionalPositiveInt(value: unknown, max: number): number | undefined {
  if (value === undefined) return undefined
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 1 || value > max) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalAttachments(value: unknown): StepInputAttachment[] | undefined {
  if (value === undefined) return undefined
  if (!Array.isArray(value) || value.length > MAX_STEP_INPUT_ATTACHMENTS) {
    throw new PreviewError('invalid_request')
  }
  const out: StepInputAttachment[] = []
  for (const item of value) {
    if (!isStepInputAttachment(item)) throw new PreviewError('invalid_request')
    out.push({
      kind: item.kind,
      name: item.name.trim(),
      ...(item.path !== undefined ? { path: item.path } : {}),
      ...(item.mimeType !== undefined ? { mimeType: item.mimeType } : {}),
      ...(item.dataUrl !== undefined ? { dataUrl: item.dataUrl } : {}),
      ...(item.attachmentId !== undefined ? { attachmentId: item.attachmentId } : {}),
    })
  }
  return out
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
  let fast: boolean | undefined
  if (value.fast !== undefined) {
    if (typeof value.fast !== 'boolean') throw new PreviewError('invalid_request')
    fast = value.fast
  }
  let host: string | null | undefined
  if (value.host !== undefined) {
    if (value.host === null) host = null
    else {
      if (typeof value.host !== 'string') throw new PreviewError('invalid_request')
      const trimmed = value.host.trim()
      if (trimmed.length > STEP_HOST_CHARS || hasControlOrSurrogate(trimmed)) {
        throw new PreviewError('invalid_request')
      }
      host = trimmed || null
    }
  }
  let project: string | null | undefined
  if (value.project !== undefined) {
    if (value.project === null) project = null
    else {
      if (typeof value.project !== 'string') throw new PreviewError('invalid_request')
      const trimmed = value.project.trim()
      if (trimmed.length > 240 || hasControlOrSurrogate(trimmed)) {
        throw new PreviewError('invalid_request')
      }
      project = trimmed || null
    }
  }
  let permissionMode: WorkflowPermissionMode | null | undefined
  if (value.permissionMode !== undefined) {
    if (value.permissionMode === null) permissionMode = null
    else if (isWorkflowPermissionMode(value.permissionMode)) permissionMode = value.permissionMode
    else throw new PreviewError('invalid_request')
  }
  return {
    agentId,
    model,
    effort,
    ...(fast !== undefined ? { fast } : {}),
    ...(host !== undefined ? { host } : {}),
    ...(project !== undefined ? { project } : {}),
    ...(permissionMode !== undefined ? { permissionMode } : {}),
  }
}

function parseAutoPool(value: unknown): AutoModelCandidate[] | null {
  if (value === null) return null
  if (!Array.isArray(value) || value.length > MAX_AUTO_MODEL_POOL) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: AutoModelCandidate[] = []
  for (const item of value) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    checkAllowedKeys(item, new Set(['agentId', 'model']))
    const agentId = parseRequiredId(item.agentId, MAX_ID_CHARS)
    if (
      !isAgentId(agentId) ||
      harnessOf(agentId) === 'fake-agent' ||
      !canRunWorkflowSteps(agentId)
    ) {
      throw new PreviewError('invalid_request')
    }
    const model = parseRequiredId(item.model, AUTO_MODEL_ID_CHARS)
    const key = `${agentId}\0${model}`
    if (!seen.has(key)) {
      seen.add(key)
      out.push({ agentId, model })
    }
  }
  return out
}

function parseStepPicksMap(value: unknown): Record<string, StepPick> | undefined {
  if (value === undefined) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length > MAX_WORKFLOW_STEPS) throw new PreviewError('invalid_request')
  const out: Record<string, StepPick> = {}
  for (const [key, rawPick] of entries) {
    const cleanKey = parseRequiredId(key, MAX_ID_CHARS)
    const parsed = parsePinPick(rawPick)
    if (parsed) {
      out[cleanKey] = {
        agentId: parsed.agentId as StepPick['agentId'],
        model: parsed.model ?? null,
        effort: parsed.effort ?? null,
        ...(parsed.fast !== undefined ? { fast: parsed.fast } : {}),
        ...(parsed.host !== undefined ? { host: parsed.host } : {}),
        ...(parsed.project !== undefined ? { project: parsed.project } : {}),
        ...(parsed.permissionMode !== undefined ? { permissionMode: parsed.permissionMode } : {}),
      }
    }
  }
  return out
}

function parseStepRolesMap(value: unknown): Record<string, string | null> | undefined {
  if (value === undefined) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length > MAX_WORKFLOW_STEPS) throw new PreviewError('invalid_request')
  const out: Record<string, string | null> = {}
  for (const [key, role] of entries) {
    const cleanKey = parseRequiredId(key, MAX_ID_CHARS)
    if (role === null) {
      out[cleanKey] = null
      continue
    }
    if (typeof role !== 'string' || !TOOL_NAME.test(role)) {
      throw new PreviewError('invalid_request')
    }
    out[cleanKey] = role
  }
  return out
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
    case 'overviewDetail':
    case 'get': {
      checkAllowedKeys(data, GET_KEYS)
      return { action: data.action, taskId: parseRequiredId(data.taskId) }
    }
    case 'overviewStep': {
      checkAllowedKeys(data, OVERVIEW_STEP_KEYS)
      if (data.mode !== 'queue' && data.mode !== 'retrigger') {
        throw new PreviewError('invalid_request')
      }
      const text = parseOptionalMultiline(data.text, TASK_TEXT_CHARS)
      if (!text) throw new PreviewError('empty_text')
      return {
        action: 'overviewStep',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: data.roundId === null ? null : parseRequiredId(data.roundId),
        mode: data.mode,
        text,
      }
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
      const roundId = parseOptionalId(data.roundId)
      const text = parseOptionalMultiline(data.text, TASK_TEXT_CHARS)
      const choice = parseOptionalSingleLine(data.choice, STEP_INPUT_CHOICE_CHARS)
      const outcome = parseOptionalId(data.outcome, MAX_OUTCOME_CHARS)
      const attachments = parseOptionalAttachments(data.attachments)
      return {
        action: 'triggerInput',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        ...(roundId !== undefined ? { roundId } : {}),
        ...(text !== undefined ? { text } : {}),
        ...(choice !== undefined ? { choice } : {}),
        ...(outcome !== undefined ? { outcome } : {}),
        ...(attachments !== undefined ? { attachments } : {}),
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
    case 'delete': {
      checkAllowedKeys(data, DELETE_KEYS)
      if (data.confirmed !== true) throw new PreviewError('invalid_request')
      return {
        action: 'delete',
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
      const title = parseOptionalSingleLine(data.title, TASK_TITLE_CHARS)
      if (data.title !== undefined && !title) throw new PreviewError('empty_text')
      if (data.pinned !== undefined && typeof data.pinned !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (data.archived !== undefined && typeof data.archived !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (data.unread !== undefined && typeof data.unread !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      let permissionMode: WorkflowPermissionMode | undefined
      if (data.permissionMode !== undefined) {
        if (!isWorkflowPermissionMode(data.permissionMode)) {
          throw new PreviewError('invalid_request')
        }
        permissionMode = data.permissionMode
      }
      if (
        title === undefined &&
        data.pinned === undefined &&
        data.archived === undefined &&
        data.unread === undefined &&
        permissionMode === undefined
      ) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'update',
        taskId: parseRequiredId(data.taskId),
        ...(title !== undefined ? { title } : {}),
        ...(data.pinned !== undefined ? { pinned: data.pinned } : {}),
        ...(data.archived !== undefined ? { archived: data.archived } : {}),
        ...(data.unread !== undefined ? { unread: data.unread } : {}),
        ...(permissionMode !== undefined ? { permissionMode } : {}),
      }
    }
    case 'completeStep': {
      checkAllowedKeys(data, COMPLETE_STEP_KEYS)
      if (data.confirmed !== undefined && data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      const roundId = parseOptionalId(data.roundId)
      const outcome = parseOptionalId(data.outcome, MAX_OUTCOME_CHARS)
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      return {
        action: 'completeStep',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        ...(roundId !== undefined ? { roundId } : {}),
        ...(outcome !== undefined ? { outcome } : {}),
        ...(note !== undefined ? { note } : {}),
      }
    }
    case 'retriggerStep': {
      checkAllowedKeys(data, RETRIGGER_STEP_KEYS)
      if (data.confirmed !== undefined && data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      const expectedRoundId =
        data.expectedRoundId === undefined
          ? undefined
          : data.expectedRoundId === null
            ? null
            : parseRequiredId(data.expectedRoundId)
      const text = parseOptionalMultiline(data.text, TASK_TEXT_CHARS)
      const choice = parseOptionalSingleLine(data.choice, STEP_INPUT_CHOICE_CHARS)
      const outcome = parseOptionalId(data.outcome, MAX_OUTCOME_CHARS)
      const attachments = parseOptionalAttachments(data.attachments)
      return {
        action: 'retriggerStep',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        ...(expectedRoundId !== undefined ? { expectedRoundId } : {}),
        ...(text !== undefined ? { text } : {}),
        ...(choice !== undefined ? { choice } : {}),
        ...(outcome !== undefined ? { outcome } : {}),
        ...(attachments !== undefined ? { attachments } : {}),
      }
    }
    case 'clearAsking': {
      checkAllowedKeys(data, CLEAR_ASKING_KEYS)
      if (data.confirmed !== undefined && data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'clearAsking',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
      }
    }
    case 'reopenRound': {
      checkAllowedKeys(data, REOPEN_ROUND_KEYS)
      if (data.confirmed !== undefined && data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      return {
        action: 'reopenRound',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
        roundId: parseRequiredId(data.roundId),
        ...(note !== undefined ? { note } : {}),
      }
    }
    case 'runLocal': {
      checkAllowedKeys(data, RUN_LOCAL_KEYS)
      return {
        action: 'runLocal',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
      }
    }
    case 'extendSendBackLimit': {
      checkAllowedKeys(data, EXTEND_SEND_BACK_KEYS)
      return {
        action: 'extendSendBackLimit',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
      }
    }
    case 'extendCircuitBreaker': {
      checkAllowedKeys(data, EXTEND_CIRCUIT_BREAKER_KEYS)
      const addRounds = parseOptionalPositiveInt(data.addRounds, MAX_WORKFLOW_ROUNDS)
      const addDurationMinutes = parseOptionalPositiveInt(
        data.addDurationMinutes,
        MAX_WORKFLOW_DURATION_MINUTES,
      )
      if (data.unlimited !== undefined && typeof data.unlimited !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      const unlimited = data.unlimited
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      if (addRounds === undefined && addDurationMinutes === undefined && unlimited !== true) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'extendCircuitBreaker',
        taskId: parseRequiredId(data.taskId),
        ...(addRounds !== undefined ? { addRounds } : {}),
        ...(addDurationMinutes !== undefined ? { addDurationMinutes } : {}),
        ...(unlimited !== undefined ? { unlimited } : {}),
        ...(note !== undefined ? { note } : {}),
      }
    }
    case 'ignorePlanLimits': {
      checkAllowedKeys(data, IGNORE_PLAN_LIMITS_KEYS)
      const stepId = parseOptionalId(data.stepId)
      const note = parseOptionalMultiline(data.note, TASK_NOTE_CHARS)
      return {
        action: 'ignorePlanLimits',
        taskId: parseRequiredId(data.taskId),
        ...(stepId !== undefined ? { stepId } : {}),
        ...(note !== undefined ? { note } : {}),
      }
    }
    case 'setAutoPool': {
      checkAllowedKeys(data, SET_AUTO_POOL_KEYS)
      return {
        action: 'setAutoPool',
        taskId: parseRequiredId(data.taskId),
        pool: parseAutoPool(data.pool),
      }
    }
    case 'allowSharedReview': {
      checkAllowedKeys(data, ALLOW_SHARED_REVIEW_KEYS)
      return {
        action: 'allowSharedReview',
        taskId: parseRequiredId(data.taskId),
        stepId: parseRequiredId(data.stepId),
      }
    }
    case 'sessions': {
      checkAllowedKeys(data, SESSIONS_KEYS)
      return { action: 'sessions', taskId: parseRequiredId(data.taskId) }
    }
    case 'readStepSession': {
      checkAllowedKeys(data, READ_STEP_SESSION_KEYS)
      return {
        action: 'readStepSession',
        taskId: parseRequiredId(data.taskId),
        sessionId: parseRequiredId(data.sessionId),
      }
    }
    case 'promptStepSession': {
      checkAllowedKeys(data, PROMPT_STEP_SESSION_KEYS)
      const text = parseOptionalMultiline(data.text, TASK_TEXT_CHARS)
      if (!text) throw new PreviewError('invalid_request')
      return {
        action: 'promptStepSession',
        taskId: parseRequiredId(data.taskId),
        sessionId: parseRequiredId(data.sessionId),
        text,
      }
    }
    case 'cancelStepSession': {
      checkAllowedKeys(data, CANCEL_STEP_SESSION_KEYS)
      return {
        action: 'cancelStepSession',
        taskId: parseRequiredId(data.taskId),
        sessionId: parseRequiredId(data.sessionId),
      }
    }
    case 'saveWorkflow': {
      checkAllowedKeys(data, SAVE_WORKFLOW_KEYS)
      if (data.confirmed !== undefined && data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      let expectedWorkflowHash: string | undefined
      if (data.expectedWorkflowHash !== undefined) {
        const parsed = parseRequiredId(data.expectedWorkflowHash, 64)
        if (!WORKFLOW_HASH_RE.test(parsed)) throw new PreviewError('invalid_request')
        expectedWorkflowHash = parsed
      }
      return {
        action: 'saveWorkflow',
        taskId: parseRequiredId(data.taskId),
        ...(expectedWorkflowHash !== undefined ? { expectedWorkflowHash } : {}),
      }
    }
    case 'publishWorkflow': {
      checkAllowedKeys(data, PUBLISH_WORKFLOW_KEYS)
      return { action: 'publishWorkflow', taskId: parseRequiredId(data.taskId) }
    }
    case 'checkRoles': {
      checkAllowedKeys(data, CHECK_ROLES_KEYS)
      const hasId = data.workflowId !== undefined
      const hasText = data.text !== undefined
      if (hasId === hasText) throw new PreviewError('invalid_request')
      let workflowId: string | undefined
      if (hasId) {
        if (
          typeof data.workflowId !== 'string' ||
          data.workflowId.length > WORKFLOW_ID_CHARS ||
          !WORKFLOW_ID_RE.test(data.workflowId)
        ) {
          throw new PreviewError('invalid_request')
        }
        workflowId = data.workflowId
      }
      let text: string | undefined
      if (hasText) {
        if (typeof data.text !== 'string' || hasForbiddenMultilineChars(data.text)) {
          throw new PreviewError('invalid_request')
        }
        if (data.text.trim().length === 0) throw new PreviewError('empty_text')
        if (Buffer.byteLength(data.text, 'utf8') > WORKFLOW_FILE_BYTES) {
          throw new PreviewError('text_too_long')
        }
        text = data.text
      }
      const pins = parseStepPicksMap(data.pins)
      const stepOverrides = parseStepPicksMap(data.stepOverrides)
      const stepRoles = parseStepRolesMap(data.stepRoles)
      return {
        action: 'checkRoles',
        ...(workflowId !== undefined ? { workflowId } : {}),
        ...(text !== undefined ? { text } : {}),
        ...(pins !== undefined ? { pins } : {}),
        ...(stepOverrides !== undefined ? { stepOverrides } : {}),
        ...(stepRoles !== undefined ? { stepRoles } : {}),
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

function sanitizePositiveInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isInteger(value) && value >= 1 ? value : null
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
  const question = sanitizeMultiline(raw.question, QUESTION_CHARS)
  const rounds =
    typeof raw.rounds === 'number' && Number.isSafeInteger(raw.rounds) && raw.rounds >= 0
      ? raw.rounds
      : 0
  const agentId = sanitizeAgentId(raw.agentId)
  const sessionId =
    raw.hostId || isFakeAgentId(raw.agentId) ? undefined : sanitizeLine(raw.sessionId, MAX_ID_CHARS)
  const displayName = sanitizeLine(raw.displayName, MAX_DISPLAY_CHARS)
  const roundStartedAt = sanitizeTimestamp(raw.roundStartedAt)
  const roundSessionIds = new Set<string>()
  if (Array.isArray(raw.roundSessions)) {
    for (const round of raw.roundSessions.slice(-MAX_ROUNDS)) {
      if (!isRecord(round) || round.hostId || isFakeAgentId(round.agentId)) continue
      const sid = sanitizeLine(round.sessionId, MAX_ID_CHARS)
      if (sid) roundSessionIds.add(sid)
    }
  }
  const startedAt = sanitizeTimestamp(raw.startedAt)
  const endedAt = sanitizeTimestamp(raw.endedAt)
  return {
    id,
    name,
    ...(displayName ? { displayName } : {}),
    ...(roundStartedAt !== undefined ? { roundStartedAt } : {}),
    ...(roundSessionIds.size ? { roundSessionIds: [...roundSessionIds] } : {}),
    ...(prefix !== undefined ? { prefix } : {}),
    ...(mode !== undefined ? { mode } : {}),
    state,
    ...(question !== undefined ? { question } : {}),
    rounds,
    ...(agentId !== undefined ? { agentId } : {}),
    ...(sessionId !== undefined ? { sessionId } : {}),
    ...(startedAt !== undefined ? { startedAt } : {}),
    ...(endedAt !== undefined ? { endedAt } : {}),
  }
}

type ProjectPathResolver = (rawPath: unknown) => string | undefined

// Keep only edges that address projected steps. Legacy summaries have no topology.
function projectSummaryEdges(
  raw: unknown,
  steps: WireTaskStepSummary[],
): WireSummaryEdge[] | undefined {
  if (!Array.isArray(raw)) return undefined
  const ids = new Set(steps.map((step) => step.id))
  const edges: WireSummaryEdge[] = []
  for (const edge of raw.slice(0, MAX_WORKFLOW_STEPS * MAX_WORKFLOW_STEPS)) {
    if (!isRecord(edge) || !Array.isArray(edge.to)) continue
    const from = sanitizeLine(edge.from, MAX_ID_CHARS)
    const outcome = sanitizeLine(edge.outcome, MAX_OUTCOME_CHARS)
    if (!from || !ids.has(from) || !outcome) continue
    const label = sanitizeLine(edge.label, MAX_DISPLAY_CHARS)
    const to: string[] = []
    for (const target of edge.to.slice(0, MAX_WORKFLOW_STEPS)) {
      if (typeof target === 'string' && ids.has(target) && !to.includes(target)) to.push(target)
    }
    const end = edge.end === 'done' || edge.end === 'dropped' ? edge.end : undefined
    if (!to.length && !end) continue
    const taken = sanitizeTimestamp(edge.taken)
    const limit = sanitizeTimestamp(edge.limit)
    edges.push({
      from,
      outcome,
      to,
      ...(label ? { label } : {}),
      ...(end ? { end } : {}),
      ...(typeof edge.back === 'boolean' ? { back: edge.back } : {}),
      ...(taken !== undefined ? { taken } : {}),
      ...(limit !== undefined ? { limit } : {}),
    })
  }
  return edges
}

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
  const edges = projectSummaryEdges(raw.edges, steps)
  const sendBackLimit = sanitizeTimestamp(raw.sendBackLimit)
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
  const fromSessionId = isRecord(raw.from)
    ? sanitizeLine(raw.from.sessionId, MAX_ID_CHARS)
    : undefined

  const archivedAt = sanitizeTimestamp(raw.archivedAt)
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
    ...(archivedAt !== undefined ? { archivedAt } : {}),
    unread: raw.unread === true,
    ...(raw.manualUnread === true ? { manualUnread: true } : {}),
    ...(fromSessionId !== undefined ? { fromSessionId } : {}),
    createdAt,
    updatedAt,
    ...(endedAt !== undefined ? { endedAt } : {}),
    steps,
    ...(edges ? { edges } : {}),
    ...(sendBackLimit !== undefined ? { sendBackLimit } : {}),
  }
}

function projectStepPick(raw: unknown): WireStepPick | null {
  if (!isRecord(raw)) return null
  const agentId = sanitizeAgentId(raw.agentId)
  if (!agentId) return null
  const model = sanitizeLine(raw.model, AUTO_MODEL_ID_CHARS) ?? null
  const effort = sanitizeLine(raw.effort, MAX_EFFORT_CHARS) ?? null
  const host = sanitizeLine(raw.host, STEP_HOST_CHARS)
  const project = sanitizeLine(raw.project, 240)
  const permissionMode =
    typeof raw.permissionMode === 'string' && isWorkflowPermissionMode(raw.permissionMode)
      ? raw.permissionMode
      : undefined
  return {
    agentId,
    model,
    effort,
    ...(typeof raw.fast === 'boolean' ? { fast: raw.fast } : {}),
    ...(host !== undefined ? { host } : {}),
    ...(project !== undefined ? { project } : {}),
    ...(permissionMode !== undefined ? { permissionMode } : {}),
  }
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
  const question = sanitizeMultiline(raw.question, QUESTION_CHARS)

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
    asking: raw.asking === true || question !== undefined,
    awaitingUser: raw.awaitingUser === true,
    ...(question !== undefined ? { question } : {}),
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
      const question = sanitizeMultiline(raw.question, QUESTION_CHARS)
      return {
        kind: 'asking',
        stepId,
        roundId,
        sessionId,
        ...(hostName !== undefined ? { hostName } : {}),
        ...(question !== undefined ? { question } : {}),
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
      let issues: WirePoolIssue[] | undefined
      if ('issues' in reason && Array.isArray(reason.issues)) {
        const projected: WirePoolIssue[] = []
        for (const item of reason.issues.slice(0, MAX_POOL_ISSUES)) {
          if (!isRecord(item)) continue
          const iAgent = sanitizeAgentId(item.agentId)
          const iWhy = sanitizeLine(item.why, 40)
          if (!iAgent || !iWhy) continue
          const iModel = sanitizeLine(item.model, AUTO_MODEL_ID_CHARS)
          const iResets = sanitizeTimestamp(item.resetsAt)
          projected.push({
            agentId: iAgent,
            ...(iModel !== undefined ? { model: iModel } : {}),
            why: iWhy,
            ...(iResets !== undefined ? { resetsAt: iResets } : {}),
          })
        }
        if (projected.length > 0) issues = projected
      }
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
        ...(issues !== undefined ? { issues } : {}),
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
      const maxRounds = sanitizePositiveInt((raw as Record<string, unknown>).maxRounds)
      const maxDurationMinutes = sanitizePositiveInt(
        (raw as Record<string, unknown>).maxDurationMinutes,
      )
      return {
        kind: 'circuit_breaker',
        stepId,
        reason,
        rounds,
        elapsedMs,
        limit,
        maxRounds,
        maxDurationMinutes,
      }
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

function projectAutoPoolCandidates(raw: unknown): AutoModelCandidate[] | null | undefined {
  if (raw === undefined) return undefined
  if (raw === null) return null
  if (!Array.isArray(raw)) return undefined
  const out: AutoModelCandidate[] = []
  for (const item of raw.slice(0, MAX_AUTO_MODEL_POOL)) {
    if (!isRecord(item)) continue
    const agentId = sanitizeAgentId(item.agentId)
    const model = sanitizeLine(item.model, AUTO_MODEL_ID_CHARS)
    if (agentId && model && isAgentId(agentId)) out.push({ agentId, model })
  }
  return out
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

  let circuitBreaker: WireCircuitBreakerState | null = null
  if (isRecord(raw.circuitBreaker)) {
    const rawTripped = isRecord(raw.circuitBreaker.tripped) ? raw.circuitBreaker.tripped : null
    const trippedKind =
      rawTripped &&
      typeof rawTripped.kind === 'string' &&
      BREAKER_KINDS.has(rawTripped.kind as CircuitBreakerKind)
        ? (rawTripped.kind as CircuitBreakerKind)
        : null
    const tripped =
      trippedKind && rawTripped
        ? {
            kind: trippedKind,
            at: sanitizeTimestamp(rawTripped.at) ?? 0,
            rounds:
              typeof rawTripped.rounds === 'number' && Number.isSafeInteger(rawTripped.rounds)
                ? rawTripped.rounds
                : 0,
            elapsedMs:
              typeof rawTripped.elapsedMs === 'number' && Number.isSafeInteger(rawTripped.elapsedMs)
                ? rawTripped.elapsedMs
                : 0,
            limit: sanitizePositiveInt(rawTripped.limit) ?? 1,
          }
        : null
    circuitBreaker = {
      maxRounds: sanitizePositiveInt(raw.circuitBreaker.maxRounds),
      maxDurationMinutes: sanitizePositiveInt(raw.circuitBreaker.maxDurationMinutes),
      tripped,
    }
  }
  const circuitBreakerTripped =
    circuitBreaker?.tripped !== null && circuitBreaker?.tripped !== undefined

  const rawPerm = isRecord(raw.permission) ? raw.permission : null
  const permissionLevel =
    rawPerm && typeof rawPerm.level === 'string' && isWorkflowPermissionMode(rawPerm.level)
      ? rawPerm.level
      : null
  const permissionMode =
    rawPerm && typeof rawPerm.mode === 'string' ? (sanitizeLine(rawPerm.mode, 40) ?? null) : null

  const rawStepModel = isRecord(raw.stepModel) ? raw.stepModel : null
  const autoPool =
    rawStepModel?.mode === 'auto' && rawStepModel.pool !== undefined
      ? projectAutoPoolCandidates(rawStepModel.pool)
      : projectAutoPoolCandidates(raw.autoPool)
  const autoPoolSource = sanitizeLine(
    (rawStepModel?.mode === 'auto' ? rawStepModel.poolSource : undefined) ?? raw.autoPoolSource,
    40,
  )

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
  const hasFromSession =
    isRecord(raw.from) &&
    typeof raw.from.sessionId === 'string' &&
    raw.from.sessionId.trim().length > 0
  const canPublish = saveEligible && hasFromSession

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
    permissionLevel,
    permissionMode,
    ...(autoPool !== undefined ? { autoPool } : {}),
    ...(autoPoolSource !== undefined ? { autoPoolSource } : {}),
    circuitBreaker,
    circuitBreakerTripped,
    saveWorkflow: {
      eligible: saveEligible,
      canPublish,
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

function projectRoleCheckSteps(raw: unknown): WireRoleCheckStep[] {
  if (!Array.isArray(raw)) return []
  const out: WireRoleCheckStep[] = []
  for (const item of raw) {
    if (!isRecord(item)) continue
    const id = sanitizeLine(item.id, MAX_ID_CHARS)
    if (!id) continue
    const hostId = sanitizeLine(item.hostId, 128) ?? null
    const host = sanitizeLine(item.host, STEP_HOST_CHARS) ?? null
    out.push({ id, hostId, host })
  }
  return out
}

function projectRoleCheck(raw: unknown): Omit<WireRoleCheckResult, 'action'> {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const missing: WireRoleCheckResult['missing'] = []
  if (Array.isArray(raw.missing)) {
    for (const item of raw.missing) {
      if (!isRecord(item)) continue
      const role = sanitizeLine(item.role, 80)
      if (!role) continue
      const roles: { ref: string; title: string }[] = []
      if (Array.isArray(item.roles)) {
        for (const r of item.roles) {
          if (!isRecord(r)) continue
          const ref = sanitizeLine(r.ref, 80)
          const title = sanitizeLine(r.title, MAX_DISPLAY_CHARS) ?? ref
          if (ref && title) roles.push({ ref, title })
        }
      }
      const sameNameAgent = sanitizeLine(item.sameNameAgent, 80) ?? null
      missing.push({ role, steps: projectRoleCheckSteps(item.steps), roles, sameNameAgent })
    }
  }
  const unchecked: WireRoleCheckResult['unchecked'] = []
  if (Array.isArray(raw.unchecked)) {
    for (const item of raw.unchecked) {
      if (!isRecord(item)) continue
      const why =
        item.why === 'offline' || item.why === 'unsupported' || item.why === 'failed'
          ? item.why
          : 'failed'
      const host = sanitizeLine(item.host, STEP_HOST_CHARS) ?? null
      unchecked.push({ host, why, steps: projectRoleCheckSteps(item.steps) })
    }
  }
  return { missing, unchecked }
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
    canPublish: view.saveWorkflow.canPublish,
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
      ...(r.sessionId !== undefined ? { sessionId: r.sessionId } : {}),
      ...(r.stuck ? { stuckReason: r.stuck.reason } : {}),
    })),
    needs: view.needs,
  }
}

function extractUserContentText(content: unknown): string {
  if (!Array.isArray(content)) return ''
  const parts: string[] = []
  for (const part of content) {
    if (isRecord(part) && part.type === 'text' && typeof part.text === 'string') {
      const cleaned = sanitizeMultiline(part.text, MAX_PROMPT_PREVIEW_CHARS)
      if (cleaned) parts.push(cleaned)
    } else if (isRecord(part) && part.type === 'image') {
      parts.push('[image]')
    } else if (isRecord(part) && part.type === 'file') {
      const name = sanitizeLine(part.name, 80) ?? 'file'
      parts.push(`[file: ${name}]`)
    }
  }
  return parts.join('\n').trim()
}

function projectStepSessionSnapshot(
  action: 'readStepSession' | 'promptStepSession',
  revision: number,
  taskId: string,
  sessionId: string,
  raw: unknown,
): WireStepSessionResult {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const sess = isRecord(raw.session) ? raw.session : null
  const title = sanitizeLine(sess?.title, MAX_DISPLAY_CHARS) ?? ''
  const status = sanitizeLine(sess?.status, 40) ?? 'ready'
  const archived = sess?.archivedAt !== undefined && sess?.archivedAt !== null
  const rawEntries = Array.isArray(raw.entries) ? raw.entries : []
  const entries: WireStepSessionMessage[] = []
  for (const item of rawEntries.slice(-60)) {
    if (!isRecord(item) || typeof item.kind !== 'string') continue
    const id = sanitizeLine(item.id, MAX_ID_CHARS) ?? `e-${entries.length}`
    const at = sanitizeTimestamp(item.at)
    if (item.kind === 'user') {
      const text = extractUserContentText(item.content)
      if (!text) continue
      entries.push({
        id,
        role: item.kettu === true ? 'kettu' : 'user',
        text,
        ...(at !== undefined ? { at } : {}),
      })
    } else if (item.kind === 'agent') {
      const text = sanitizeMultiline(item.markdown, MAX_PROMPT_PREVIEW_CHARS) ?? ''
      if (!text && item.streaming !== true) continue
      entries.push({
        id,
        role: 'assistant',
        text: text || '…',
        ...(item.streaming === true ? { streaming: true } : {}),
        ...(at !== undefined ? { at } : {}),
      })
    } else if (item.kind === 'thought') {
      const text = sanitizeMultiline(item.markdown, 600)
      if (!text) continue
      entries.push({
        id,
        role: 'thought',
        text,
        ...(item.streaming === true ? { streaming: true } : {}),
      })
    } else if (item.kind === 'tool') {
      const toolName =
        sanitizeLine(item.title, 120) ??
        sanitizeLine(item.name, 120) ??
        sanitizeLine(item.toolName, 120) ??
        'Tool'
      const statusLabel = sanitizeLine(item.status, 32) ?? ''
      const pending =
        statusLabel === 'running' || statusLabel === 'waiting' || statusLabel === 'pending'
      entries.push({
        id,
        role: 'tool',
        text: statusLabel ? `${toolName} (${statusLabel})` : toolName,
        toolName,
        ...(pending ? { pending: true } : {}),
      })
    } else if (item.kind === 'notice') {
      const nTitle = sanitizeLine(item.title, 160) ?? ''
      const nDesc = sanitizeMultiline(item.description, 400) ?? ''
      const text = [nTitle, nDesc].filter(Boolean).join('\n')
      if (!text) continue
      entries.push({ id, role: 'notice', text })
    }
  }
  return {
    action,
    revision,
    taskId,
    sessionId,
    title,
    status,
    archived,
    totalEntries: rawEntries.length,
    entries,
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
  private readonly overviewSends = new Map<string, { text: string; requestId: string }>()
  private readonly knownSummaries = new Map<string, WireTaskSummary>()
  private readonly knownViews = new Map<string, KnownTaskView>()
  private readonly knownSavedWorkflows = new Map<string, WireSavedWorkflowRef>()
  private readonly archivedStepSessions = new Set<string>()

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
    roundId: string | undefined,
    expectedState: RoundState,
  ): KnownRoundMeta {
    if (known.status !== 'running' || known.circuitBreakerTripped) {
      throw new PreviewError('conflict')
    }
    const stepRounds = known.rounds.filter((r) => r.stepId === stepId)
    const latest = stepRounds[stepRounds.length - 1]
    if (
      !latest ||
      (roundId !== undefined && latest.id !== roundId) ||
      latest.state !== expectedState
    ) {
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

        case 'overviewDetail':
        case 'overviewStep': {
          const known = this.knownSummaries.get(req.taskId)
          if (!known || known.archived) throw new PreviewError('not_found')
          const raw = await this.ctx.port.request('tasks.get', { taskId: req.taskId })
          if (this.closing || raw?.id !== req.taskId) throw new PreviewError('request_failed')
          const task = projectTaskView(raw, this.ctx.locale(), this.authorizedProjectPath)
          if (!task || task.archived) throw new PreviewError('not_found')
          const current = this.knownSummaries.get(req.taskId)
          if (!current || current.archived || current.updatedAt > task.updatedAt) {
            throw new PreviewError('conflict')
          }
          const steps = task.workflowSteps.map((step) => {
            const round = task.rounds.findLast((r) => r.stepId === step.id)
            const source = raw.rounds?.findLast((r) => r.stepId === step.id)
            const mode = resolveTaskStepSendMode({
              taskStatus: current.status,
              viewStatus: task.status,
              round: source,
            })
            const blocked =
              task.status === 'cancelled' ||
              task.circuitBreakerTripped ||
              source?.id !== round?.id ||
              (mode === 'queue' &&
                (!round?.sessionId || this.archivedStepSessions.has(round.sessionId)))
            return {
              id: step.id,
              roundId: round?.id ?? null,
              ...(!blocked ? { mode } : {}),
              ...(round?.note ? { note: round.note } : {}),
              ...(round?.document ? { document: round.document } : {}),
              ...(round?.outcome ? { outcome: round.outcome } : {}),
              ...(round?.stuck?.detail ? { problem: round.stuck.detail } : {}),
            }
          })
          if (req.action === 'overviewDetail') {
            const summary = projectTaskSummary(raw, this.authorizedProjectPath)
            if (!summary) throw new PreviewError('request_failed')
            // Older hosts expose topology only on the full workflow.
            let edges = task.edges
            if (!edges && Array.isArray(raw.arrows)) {
              const { taskViewToSummaryEdges } = await import('@shared/overview-flow')
              edges = projectSummaryEdges(
                taskViewToSummaryEdges(raw, this.ctx.locale()),
                task.steps,
              )
            }
            return {
              action: req.action,
              task: {
                ...summary,
                steps: task.steps,
                workflowName: task.workflowName,
                ...(edges ? { edges } : {}),
              },
              text: task.text,
              outputs: task.deliverables,
              steps,
            }
          }
          const step = steps.find((s) => s.id === req.stepId)
          if (!step || step.mode !== req.mode || step.roundId !== req.roundId) {
            throw new PreviewError('conflict')
          }
          const key = JSON.stringify([req.taskId, req.stepId, req.mode, req.roundId])
          let sent = this.overviewSends.get(key)
          if (sent?.text !== req.text) {
            sent = { text: req.text, requestId: randomUUID() }
            this.overviewSends.set(key, sent)
          }
          if (req.mode === 'queue') {
            const sessionId = task.rounds.findLast((r) => r.stepId === req.stepId)?.sessionId
            if (!sessionId) throw new PreviewError('conflict')
            await this.ctx.port.request('sessions.queue', {
              sessionId,
              content: [{ type: 'text', text: req.text }],
              language: this.ctx.locale(),
              requestId: sent.requestId,
            })
          } else {
            const updated = await this.ctx.port.request('tasks.retriggerStep', {
              taskId: req.taskId,
              stepId: req.stepId,
              text: req.text,
              requestId: sent.requestId,
            })
            this.rememberView(updated)
          }
          if (this.overviewSends.get(key) === sent) this.overviewSends.delete(key)
          return { action: req.action, taskId: req.taskId, stepId: req.stepId, mode: req.mode }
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
          const latest = this.requireLatestRound(known, req.stepId, req.roundId, 'person')
          const step = known.steps.get(req.stepId)
          if (!step) throw new PreviewError('conflict')
          if (
            step.inputChoices &&
            req.choice !== undefined &&
            !step.inputChoices.includes(req.choice)
          ) {
            throw new PreviewError('invalid_request')
          }
          const hasAttachments = req.attachments !== undefined && req.attachments.length > 0
          if (step.inputRequired && !req.text && !req.choice && !hasAttachments) {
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
            roundId: latest.id,
            ...(req.text !== undefined ? { text: req.text } : {}),
            ...(req.choice !== undefined ? { choice: req.choice } : {}),
            outcome: resolvedOutcome,
            ...(hasAttachments ? { attachments: req.attachments } : {}),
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

        case 'delete': {
          const known = this.knownViews.get(req.taskId) ?? this.knownSummaries.get(req.taskId)
          if (!known) throw new PreviewError('not_found')
          if (known.status === 'running') throw new PreviewError('conflict')
          await this.ctx.port.request('tasks.delete', { taskId: req.taskId })
          this.knownSummaries.delete(req.taskId)
          this.knownViews.delete(req.taskId)
          const result: WireDeleteTaskResult = {
            action: 'delete',
            revision: this.nextRevision(),
            taskId: req.taskId,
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
                ...(req.pick.fast !== undefined ? { fast: req.pick.fast } : {}),
                ...(req.pick.host !== undefined ? { host: req.pick.host } : {}),
                ...(req.pick.project !== undefined ? { project: req.pick.project } : {}),
                ...(req.pick.permissionMode !== undefined
                  ? { permissionMode: req.pick.permissionMode }
                  : {}),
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
            ...(req.title !== undefined ? { title: req.title } : {}),
            ...(req.pinned !== undefined ? { pinned: req.pinned } : {}),
            ...(req.archived !== undefined ? { archived: req.archived } : {}),
            ...(req.unread !== undefined ? { unread: req.unread } : {}),
            ...(req.permissionMode !== undefined ? { permissionMode: req.permissionMode } : {}),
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
          if (
            !latest ||
            (req.roundId !== undefined && latest.id !== req.roundId) ||
            !LIVE_ROUND_STATES.has(latest.state)
          ) {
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
            roundId: latest.id,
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
          if (req.expectedRoundId !== undefined && req.expectedRoundId !== currentRoundId) {
            throw new PreviewError('conflict')
          }
          const hasAttachments = req.attachments !== undefined && req.attachments.length > 0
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
            if (step.inputRequired && !req.text && !req.choice && !hasAttachments) {
              throw new PreviewError('empty_text')
            }
          } else if (!req.text && !hasAttachments) {
            throw new PreviewError('empty_text')
          }
          const raw = await this.ctx.port.request('tasks.retriggerStep', {
            taskId: req.taskId,
            stepId: req.stepId,
            ...(req.text !== undefined ? { text: req.text } : {}),
            ...(req.choice !== undefined ? { choice: req.choice } : {}),
            ...(req.outcome !== undefined ? { outcome: req.outcome } : {}),
            ...(hasAttachments ? { attachments: req.attachments } : {}),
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

        case 'runLocal': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          if (!known.steps.has(req.stepId)) throw new PreviewError('not_found')
          const raw = await this.ctx.port.request('tasks.runLocal', {
            taskId: req.taskId,
            stepId: req.stepId,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'runLocal',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'extendSendBackLimit': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          if (!known.steps.has(req.stepId)) throw new PreviewError('not_found')
          const raw = await this.ctx.port.request('tasks.extendSendBackLimit', {
            taskId: req.taskId,
            stepId: req.stepId,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'extendSendBackLimit',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'extendCircuitBreaker': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running') throw new PreviewError('conflict')
          const raw = await this.ctx.port.request('tasks.extendCircuitBreaker', {
            taskId: req.taskId,
            ...(req.addRounds !== undefined ? { addRounds: req.addRounds } : {}),
            ...(req.addDurationMinutes !== undefined
              ? { addDurationMinutes: req.addDurationMinutes }
              : {}),
            ...(req.unlimited !== undefined ? { unlimited: req.unlimited } : {}),
            ...(req.note !== undefined ? { note: req.note } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'extendCircuitBreaker',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'ignorePlanLimits': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          if (req.stepId !== undefined && !known.steps.has(req.stepId)) {
            throw new PreviewError('not_found')
          }
          const raw = await this.ctx.port.request('tasks.ignorePlanLimits', {
            taskId: req.taskId,
            ...(req.stepId !== undefined ? { stepId: req.stepId } : {}),
            ...(req.note !== undefined ? { note: req.note } : {}),
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'ignorePlanLimits',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'setAutoPool': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running') throw new PreviewError('conflict')
          const raw = await this.ctx.port.request('tasks.setAutoPool', {
            taskId: req.taskId,
            pool: req.pool,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'setAutoPool',
            revision: this.nextRevision(),
            task,
          }
          return result
        }

        case 'allowSharedReview': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'running' || known.circuitBreakerTripped) {
            throw new PreviewError('conflict')
          }
          if (!known.steps.has(req.stepId)) throw new PreviewError('not_found')
          const raw = await this.ctx.port.request('tasks.allowSharedReview', {
            taskId: req.taskId,
            stepId: req.stepId,
          })
          const task = this.rememberView(raw)
          const result: WireTaskResult = {
            action: 'allowSharedReview',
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

        case 'readStepSession': {
          const known = this.requireKnownView(req.taskId)
          if (!known.rounds.some((r) => r.sessionId === req.sessionId)) {
            throw new PreviewError('not_found')
          }
          const snapshot = await this.ctx.port.request('sessions.snapshot', {
            sessionId: req.sessionId,
          })
          const projected = projectStepSessionSnapshot(
            'readStepSession',
            this.nextRevision(),
            req.taskId,
            req.sessionId,
            snapshot,
          )
          if (projected.archived) this.archivedStepSessions.add(req.sessionId)
          else this.archivedStepSessions.delete(req.sessionId)
          return projected
        }

        case 'promptStepSession': {
          const known = this.requireKnownView(req.taskId)
          if (!known.rounds.some((r) => r.sessionId === req.sessionId)) {
            throw new PreviewError('not_found')
          }
          if (this.archivedStepSessions.has(req.sessionId)) {
            throw new PreviewError('conflict')
          }
          await this.ctx.port.request('sessions.prompt', {
            sessionId: req.sessionId,
            content: [{ type: 'text', text: req.text }],
          })
          const snapshot = await this.ctx.port.request('sessions.snapshot', {
            sessionId: req.sessionId,
          })
          const projected = projectStepSessionSnapshot(
            'promptStepSession',
            this.nextRevision(),
            req.taskId,
            req.sessionId,
            snapshot,
          )
          if (projected.archived) this.archivedStepSessions.add(req.sessionId)
          return projected
        }

        case 'cancelStepSession': {
          const known = this.requireKnownView(req.taskId)
          if (!known.rounds.some((r) => r.sessionId === req.sessionId)) {
            throw new PreviewError('not_found')
          }
          if (this.archivedStepSessions.has(req.sessionId)) {
            throw new PreviewError('conflict')
          }
          await this.ctx.port.request('sessions.cancel', { sessionId: req.sessionId })
          const result: WireCancelStepSessionResult = {
            action: 'cancelStepSession',
            revision: this.nextRevision(),
            taskId: req.taskId,
            sessionId: req.sessionId,
          }
          return result
        }

        case 'saveWorkflow': {
          const known = this.requireKnownView(req.taskId)
          const expectedHash = req.expectedWorkflowHash ?? known.workflowHash
          if (
            known.status !== 'done' ||
            !known.saveEligible ||
            !expectedHash ||
            known.workflowHash !== expectedHash ||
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
            latestTask.saveWorkflow.workflowHash !== expectedHash
          ) {
            throw new PreviewError('conflict')
          }

          const beforeLibrary = await this.ctx.port.request('workflows.list', undefined)
          const duplicate = this.findSavedInLibrary(beforeLibrary, expectedHash)
          if (duplicate) {
            this.knownSavedWorkflows.set(expectedHash, duplicate)
            latestTask.saveWorkflow.saved = duplicate
            this.knownViews.set(latestTask.id, buildKnownTaskView(latestTask))
            throw new PreviewError('conflict')
          }

          const rawSaved = await this.ctx.port.request('tasks.saveWorkflow', {
            taskId: req.taskId,
          })
          const savedRef = projectSavedWorkflowRef(rawSaved)
          if (!savedRef || savedRef.hash !== expectedHash) {
            throw new PreviewError('request_failed')
          }

          // Read back from host library to confirm the saved workflow persisted with exact hash.
          const afterLibrary = await this.ctx.port.request('workflows.list', undefined)
          const verified = this.findSavedInLibrary(afterLibrary, expectedHash, savedRef.id)
          if (!verified) {
            throw new PreviewError('request_failed')
          }

          this.knownSavedWorkflows.set(expectedHash, verified)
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

        case 'publishWorkflow': {
          const known = this.requireKnownView(req.taskId)
          if (known.status !== 'done' || !known.saveEligible) {
            throw new PreviewError('conflict')
          }
          await this.ctx.port.request('tasks.publishWorkflow', { taskId: req.taskId })
          const result: WirePublishWorkflowResult = {
            action: 'publishWorkflow',
            revision: this.nextRevision(),
            taskId: req.taskId,
          }
          return result
        }

        case 'checkRoles': {
          const base =
            req.workflowId !== undefined ? { workflowId: req.workflowId } : { text: req.text! }
          const raw: RoleCheck = await this.ctx.port.request('tasks.checkRoles', {
            ...base,
            ...(req.pins !== undefined ? { pins: req.pins } : {}),
            ...(req.stepOverrides !== undefined ? { stepOverrides: req.stepOverrides } : {}),
            ...(req.stepRoles !== undefined ? { stepRoles: req.stepRoles } : {}),
          })
          const checked = projectRoleCheck(raw)
          const result: WireRoleCheckResult = {
            action: 'checkRoles',
            ...checked,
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
    this.overviewSends.clear()
    this.knownSummaries.clear()
    this.knownViews.clear()
    this.knownSavedWorkflows.clear()
  }
}
