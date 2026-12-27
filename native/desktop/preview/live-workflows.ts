// Live workflows service for GPUI --live mode. Translates strictly validated UI actions into
// real host `workflows.*` and `tasks.start` / `tasks.checkRoles` calls, preserves host approval
// and credential boundaries (binding explicit approval strictly to the full YAML and SHA-256 hash
// shown to the user, supporting pending version approval / keepMine / undoApprove, AI planning,
// URL/file import, and session workflow suggestions), and projects credential-free payloads
// without masking failures.
import { createHash } from 'node:crypto'
import path from 'node:path'
import type { AgentOptions, AgentStatus, HostEvent, Project } from '@shared/agent-host'
import { supportsModelProviders, type AgentProvidersConfig } from '@shared/agent-providers'
import { harnessOf, isAgentId } from '@shared/agents'
import type { CommunityWorkflow } from '@shared/market-community'
import {
  isWorkflowPermissionMode,
  modeOptionIdFor,
  type WorkflowPermissionMode,
} from '@shared/permission-modes'
import { PortRequestError } from '@shared/port-rpc'
import type { ModelProvider } from '@shared/providers'
import type { AgentId } from '@shared/thread'
import {
  AUTO_MODEL_ID_CHARS,
  canRunWorkflowSteps,
  isAutoModelPool,
  isLocalHostAlias,
  LEGACY_OFFICIAL,
  MAX_AUTO_MODEL_POOL,
  MAX_WORKFLOW_DURATION_MINUTES,
  MAX_WORKFLOW_ROUNDS,
  MAX_WORKFLOW_STEPS,
  normalizeAutoModelPool,
  STEP_HOST_CHARS,
  STEP_MODES,
  TASK_NOTE_CHARS,
  TASK_TEXT_CHARS,
  TASK_TITLE_CHARS,
  TOOL_NAME,
  usableWorkflow,
  WORKFLOW_FILE_BYTES,
  WORKFLOW_ID_CHARS,
  WORKFLOW_NAME_CHARS,
  WORKFLOW_SOURCES,
  type ApprovedWorkflow,
  type ApprovedWorkflowEntry,
  type AutoModelCandidate,
  type PendingWorkflowRead,
  type RoleCheck,
  type StepMode,
  type StepOutput,
  type StepPick,
  type TaskEnd,
  type TaskStart,
  type TaskStepModelPolicy,
  type TaskView,
  type TaskWorktreeChoice,
  type WireWorkflowEntry,
  type Workflow,
  type WorkflowAddSource,
  type WorkflowPlanHistoryItem,
  type WorkflowPlanParams,
  type WorkflowPlanPrefs,
  type WorkflowPlanResult,
  type WorkflowProblem,
  type WorkflowSaveParams,
  type WorkflowSaveResult,
  type WorkflowSettings,
  type WorkflowSuggestion,
} from '@shared/workflow'
import { optionsOfPick, workflowAgents } from '../../../src/agent-host/workflow/host-agents'
import {
  addParallelSplit,
  addWorkflowStep,
  connectWorkflowSteps,
  defaultWorkflowYaml,
  inspectWorkflowYaml,
  moveWorkflowStep,
  patchWorkflowMeta,
  patchWorkflowStep,
  removeWorkflowStep,
  upgradeWorkflowYamlToV2,
  type WorkflowAstMetaPatch,
  type WorkflowAstOutcome,
  type WorkflowAstStep,
  type WorkflowAstView,
} from '@shared/workflow-ast'
import { diffWorkflows } from '@shared/workflow-diff'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const WORKFLOW_ID_RE = /^[a-z0-9][a-z0-9-]{0,63}$/
const WORKFLOW_HASH_RE = /^[0-9a-f]{64}$/
const TASK_ID_RE = /^t-[a-z0-9][a-z0-9-]{1,30}$/
const SUGGESTION_ID_RE = /^wfs-[a-z2-7]{12}$/
const STEP_ID_MAX = 64
const EFFORT_MAX = 64
const COPY_ID_MAX = 64
const PLAN_ID_MAX = 128
const URL_MAX = 2048
const FILE_NAME_MAX = 255
const REASON_MAX = 240
const MAX_DISPLAY_CHARS = 160
const MAX_DESC_CHARS = 480
const MAX_PROBLEM_AT_CHARS = 120
const MAX_PROBLEM_MSG_CHARS = 320
const MAX_PROBLEMS = 40
const MAX_PLAN_HISTORY = 16
const MAX_CONFIG_OPTIONS = 32
const MAX_OPTION_KEY_CHARS = 64
const MAX_OPTION_VALUE_CHARS = 200
const MAX_REPOS = 32
const MAX_WORKTREE_REF_CHARS = 240
// Upper bound for full un-truncated YAML display during approval review, matching host WORKFLOW_FILE_BYTES.
export const MAX_REVIEW_YAML_BYTES = WORKFLOW_FILE_BYTES

const LIST_KEYS = new Set(['action'])
const OPTIONS_KEYS = new Set(['action', 'prepare'])
const READ_KEYS = new Set(['action', 'workflowId'])
const VALIDATE_KEYS = new Set(['action', 'text'])
const EDIT_AST_KEYS = new Set([
  'action',
  'text',
  'op',
  'stepId',
  'mode',
  'direction',
  'name',
  'targetNodeId',
  'stepPatch',
  'metaPatch',
])
const STEP_PATCH_KEYS = new Set([
  'id',
  'name',
  'mode',
  'output',
  'prompt',
  'role',
  'host',
  'project',
  'hint',
  'youReview',
  'tools',
  'outcomes',
])
const META_PATCH_KEYS = new Set([
  'name',
  'shortName',
  'description',
  'when',
  'sendBackLimit',
  'maxRounds',
  'maxDurationMinutes',
])
const AST_OUTCOME_KEYS = new Set(['name', 'to', 'end', 'limit'])
const AST_TOOLS_KEYS = new Set(['mcp', 'skills'])
const ADD_KEYS = new Set(['action', 'kind', 'url', 'name', 'text'])
const SAVE_KEYS = new Set(['action', 'workflowId', 'text', 'approve'])
const PLAN_KEYS = new Set([
  'action',
  'planId',
  'prompt',
  'currentYaml',
  'history',
  'prefs',
  'language',
  'projectPath',
  'agentId',
])
const CANCEL_PLAN_KEYS = new Set(['action', 'planId'])
const UPDATE_KEYS = new Set(['action', 'workflowId'])
const APPROVE_KEYS = new Set(['action', 'workflowId', 'hash', 'confirmed'])
const KEEP_MINE_KEYS = new Set(['action', 'workflowId', 'hash'])
const UNDO_APPROVE_KEYS = new Set(['action', 'workflowId', 'copyId'])
const DUPLICATE_KEYS = new Set(['action', 'workflowId', 'approve'])
const REMOVE_KEYS = new Set(['action', 'workflowId', 'confirmed'])
const SET_ENABLED_KEYS = new Set(['action', 'workflowId', 'enabled'])
const PIN_KEYS = new Set(['action', 'workflowId', 'stepId', 'pick'])
const PIN_PICK_KEYS = new Set([
  'agentId',
  'model',
  'effort',
  'fast',
  'host',
  'project',
  'permissionMode',
])
const CHECK_ROLES_KEYS = new Set([
  'action',
  'workflowId',
  'text',
  'pins',
  'stepOverrides',
  'stepRoles',
])
const START_KEYS = new Set([
  'action',
  'workflowId',
  'projectPath',
  'agentId',
  'autoAgent',
  'text',
  'title',
  'options',
  'draftModel',
  'draftMode',
  'permissionMode',
  'stepModel',
  'ignorePlanLimits',
  'maxRounds',
  'maxDurationMinutes',
  'pins',
  'stepOverrides',
  'stepRoles',
  'rolesChecked',
  'worktree',
  'from',
  'confirmed',
])
const SUGGESTIONS_KEYS = new Set(['action', 'sessionId'])
const SUGGESTION_FILE_KEYS = new Set(['action', 'id'])
const ANSWER_SUGGESTION_KEYS = new Set([
  'action',
  'id',
  'answer',
  'reason',
  'agentId',
  'options',
  'draftModel',
  'draftMode',
  'permissionMode',
  'stepModel',
  'maxRounds',
  'maxDurationMinutes',
  'worktree',
  'language',
])
const COMMUNITY_WORKFLOW_KEYS = new Set(['action', 'id'])
const ADD_COMMUNITY_WORKFLOW_KEYS = new Set(['action', 'id', 'approve', 'update'])
const LISTING_ID_MAX = 128
const WORKTREE_KEYS = new Set(['base', 'branch', 'repositories'])
const PLAN_PREFS_KEYS = new Set(['addReview', 'allowParallel'])

const VALID_SOURCES: ReadonlySet<string> = new Set<string>([...WORKFLOW_SOURCES, LEGACY_OFFICIAL])
const VALID_APPROVALS: ReadonlySet<string> = new Set<string>([
  'approved',
  'pending',
  'changed',
  LEGACY_OFFICIAL,
])
const VALID_STEP_MODES: ReadonlySet<string> = new Set<string>(STEP_MODES)
const VALID_SUGGESTION_ANSWERS = new Set([
  'start',
  'decline',
  'another',
  'reconsider',
  'save',
  'not_save',
  'revoke',
] as const)

type SuggestionAnswerKind =
  'start' | 'decline' | 'another' | 'reconsider' | 'save' | 'not_save' | 'revoke'

export type WireAgentAvailability =
  'available' | 'unchecked' | 'missing' | 'auth_required' | 'unavailable'

export type ReviewBlockedReason = 'truncated' | 'unreadable' | 'hash_mismatch' | 'invalid'

export interface WireWorkflowAgentModel {
  id: string
  name: string
  efforts: string[]
}

export interface WireWorkflowAgent {
  id: string
  name: string
  harnessId: string
  state: WireAgentAvailability
  allowedForAuto: boolean
  byDefaultForAuto: boolean
  models: WireWorkflowAgentModel[]
  efforts: string[]
  needsRead: boolean
  readFailed?: boolean
}

export interface WireWorkflowProject {
  path: string
  name: string
  missing: boolean
}

export interface WireWorkflowProblem {
  at: string
  message: string
}

export interface WireStepPin {
  agentId: string
  model: string | null
  effort: string | null
  fast?: boolean
  host?: string | null
  project?: string | null
  permissionMode?: WorkflowPermissionMode | null
}

export interface WireWorkflowOutcome {
  name: string
  to: string[]
  end: 'done' | 'dropped' | null
}

export interface WireWorkflowStep {
  id: string
  name: string
  mode: StepMode
  by: 'agent' | 'you'
  handIn: 'document' | 'outcome' | 'note'
  youReview: boolean
  role: string | null
  host: string | null
  reviewOf: string[]
  hint: string | null
  outcomes: WireWorkflowOutcome[]
  pin: WireStepPin | null
}

export interface WirePendingVersionSummary {
  hash: string
  version: string | null
  at: number
  edited: boolean
  keepable: boolean
}

export interface WirePendingVersionRead extends WirePendingVersionSummary {
  text: string | null
  reviewable: boolean
  reviewBlockedReason: ReviewBlockedReason | null
  problems: WireWorkflowProblem[]
  stepCount: number
  steps: WireWorkflowStep[]
  diffSummary: WireReviewSummary | null
}

export interface WireWorkflowItem {
  id: string
  name: string
  shortName: string | null
  description: string
  when: string | null
  format: number | null
  source: string
  originKind: string | null
  communityListingId: string | null
  communityHandle: string | null
  communityVersion: string | null
  githubUrl: string | null
  fileName: string | null
  readOnly: boolean
  removable: boolean
  pluginName: string | null
  hash: string | null
  approval: 'approved' | 'pending' | 'changed' | 'official'
  enabled: boolean
  usable: boolean
  edited: boolean
  kept: boolean
  pending: WirePendingVersionSummary | null
  stepCount: number
  sendBackLimit: number | null
  maxRounds: number | null
  maxDurationMinutes: number | null
  problems: WireWorkflowProblem[]
  steps: WireWorkflowStep[]
  addedAt: number | null
  approvedAt: number | null
  changedAt: number | null
}

export interface WireWorkflowAstOutcome {
  name: string
  to: string[]
  end: 'done' | 'dropped' | null
  limit: number | null
}

export interface WireWorkflowAstStep {
  id: string
  name: string
  mode: StepMode
  output: StepOutput
  prompt: string
  role: string
  host: string
  project: string
  hint: string
  youReview: boolean
  tools: { mcp: string[]; skills: string[] }
  outcomes: WireWorkflowAstOutcome[]
}

export interface WireWorkflowAstMeta {
  name: string
  shortName: string
  description: string
  when: string
  sendBackLimit: number
  maxRounds: number | null
  maxDurationMinutes: number | null
  localesCount: number
  hasComments: boolean
}

export interface WireReviewSummary {
  mcpTools: string[]
  skills: string[]
  remoteHosts: string[]
  agentStepCount: number
  humanGateCount: number
  changed: boolean
  hasBaseline: boolean
  riskFlags: string[]
  metaChanged: string[]
  stepsAdded: string[]
  stepsRemoved: string[]
  stepsModified: string[]
  toolsAddedMcp: string[]
  toolsAddedSkills: string[]
  pinsKept: string[]
  pinsDropped: string[]
}

export interface WireCommunityWorkflowPreview {
  name: string
  shortName: string | null
  description: string
  when: string | null
  format: number | null
  stepCount: number
  sendBackLimit: number | null
  maxRounds: number | null
  maxDurationMinutes: number | null
  steps: WireWorkflowStep[]
  mcpTools: string[]
  skills: string[]
  remoteHosts: string[]
  agentStepCount: number
  humanGateCount: number
}

export interface WireWorkflowLibrarySnapshot {
  workflows: WireWorkflowItem[]
  defaultYaml: string
}

export interface WireWorkflowOptions {
  agents: WireWorkflowAgent[]
  projects: WireWorkflowProject[]
  autoModelPool: AutoModelCandidate[] | null
}

export interface WireRoleCheckStep {
  id: string
  hostId: string | null
  host: string | null
}

export interface WireMissingRole {
  role: string
  steps: WireRoleCheckStep[]
  roles: { ref: string; title: string }[]
  sameNameAgent: string | null
}

export interface WireUncheckedRoles {
  host: string | null
  why: 'offline' | 'unsupported' | 'failed'
  steps: WireRoleCheckStep[]
}

export interface WireRoleCheck {
  missing: WireMissingRole[]
  unchecked: WireUncheckedRoles[]
}

export interface WireSuggestedTool {
  kind: 'mcp' | 'skill'
  ref: string
  title: string
  description: string | null
  setup: 'none' | 'sign-in' | 'keys'
}

export interface WireWorkflowSuggestion {
  id: string
  sessionId: string
  purpose: 'start' | 'save'
  sourceKind: 'library' | 'marketplace' | 'draft'
  workflowId: string | null
  workflowName: string
  workflowDescription: string
  stepCount: number
  steps: WireWorkflowStep[]
  hash: string
  approves: boolean
  task: string
  title: string | null
  agentId: string
  tools: WireSuggestedTool[]
  facts: {
    pastMs: number | null
    runs: number
    worktree: boolean | null
  }
  answerKind: string
  startedTaskId: string | null
  savedWorkflowId: string | null
  revokedReason: string | null
  createdAt: number
}

type RefreshOutcome =
  | (WireWorkflowLibrarySnapshot & { refreshed: true })
  | { refreshed: false; refreshError: SafeErrorCode }

interface TrackedWorkflow {
  id: string
  readOnly: boolean
  removable: boolean
  usable: boolean
  originKind: string | null
  communityListingId: string | null
  communityVersion: string | null
  agentStepIds: Set<string>
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'options'; prepare?: AgentId[] }
  | { action: 'read'; workflowId: string }
  | { action: 'validate'; text: string }
  | {
      action: 'editAst'
      text: string
      op:
        | 'addStep'
        | 'addParallelSplit'
        | 'moveStep'
        | 'removeStep'
        | 'upgradeToV2'
        | 'patchStep'
        | 'patchMeta'
        | 'connectSteps'
      stepId?: string
      mode?: StepMode
      direction?: -1 | 1
      name?: string
      targetNodeId?: string
      stepPatch?: Partial<WorkflowAstStep>
      metaPatch?: WorkflowAstMetaPatch
    }
  | { action: 'add'; source: WorkflowAddSource }
  | { action: 'save'; workflowId?: string; text: string; approve?: boolean }
  | {
      action: 'plan'
      planId?: string
      prompt: string
      currentYaml?: string
      history?: WorkflowPlanHistoryItem[]
      prefs?: WorkflowPlanPrefs
      language?: string
      projectPath?: string
      agentId?: AgentId
    }
  | { action: 'cancelPlan'; planId: string }
  | { action: 'update'; workflowId: string }
  | { action: 'approve'; workflowId: string; hash: string }
  | { action: 'keepMine'; workflowId: string; hash: string }
  | { action: 'undoApprove'; workflowId: string; copyId: string }
  | { action: 'duplicate'; workflowId: string; approve: boolean }
  | { action: 'remove'; workflowId: string }
  | { action: 'setEnabled'; workflowId: string; enabled: boolean }
  | {
      action: 'pin'
      workflowId: string
      stepId: string
      pick: StepPick | null
    }
  | {
      action: 'checkRoles'
      workflowId?: string
      text?: string
      pins?: Record<string, StepPick>
      stepOverrides?: Record<string, StepPick>
      stepRoles?: Record<string, string | null>
    }
  | {
      action: 'start'
      workflowId: string
      projectPath: string
      agentId: AgentId
      autoAgent?: boolean
      text: string
      title?: string
      options: Record<string, string | boolean>
      draftModel?: string
      draftMode?: string
      permissionMode?: WorkflowPermissionMode | 'inherit'
      stepModel?: TaskStepModelPolicy
      ignorePlanLimits?: boolean
      maxRounds?: number | null
      maxDurationMinutes?: number | null
      pins?: Record<string, StepPick>
      stepOverrides?: Record<string, StepPick>
      stepRoles?: Record<string, string | null>
      rolesChecked?: boolean
      worktree?: TaskWorktreeChoice
      from?: { sessionId: string }
    }
  | { action: 'suggestions'; sessionId: string }
  | { action: 'suggestionFile'; id: string }
  | {
      action: 'answerSuggestion'
      id: string
      answer: SuggestionAnswerKind
      reason?: string
      agentId?: AgentId
      options?: Record<string, string | boolean>
      permissionMode?: WorkflowPermissionMode | 'inherit'
      stepModel?: TaskStepModelPolicy
      maxRounds?: number | null
      maxDurationMinutes?: number | null
      worktree?: TaskWorktreeChoice
      language?: string
    }
  | { action: 'communityWorkflow'; id: string }
  | { action: 'addCommunityWorkflow'; id: string; approve: boolean; update: boolean }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertAllowedKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function hasForbiddenControl(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code < 0x20 || code === 0x7f) return true
  }
  return false
}

function hasForbiddenMultiline(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code === 0x09 || code === 0x0a || code === 0x0d) continue
    if (code < 0x20 || code === 0x7f) return true
  }
  return false
}

function stripControls(value: string): string {
  let out = ''
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code < 0x20 || code === 0x7f) out += ' '
    else out += value[i]
  }
  return out
}

function safeDisplay(value: unknown, max = MAX_DISPLAY_CHARS): string {
  if (typeof value !== 'string') return ''
  return stripControls(value).replace(/\s+/g, ' ').trim().slice(0, max)
}

function sha256Hex(source: string): string {
  return createHash('sha256').update(source, 'utf8').digest('hex')
}

function optTimestamp(value: unknown): number | null {
  if (typeof value === 'number' && Number.isSafeInteger(value) && value >= 0) return value
  return null
}

function optPositiveInt(value: unknown): number | null {
  if (typeof value === 'number' && Number.isInteger(value) && value >= 1) return value
  return null
}

function mapHostError(error: unknown, fallback: SafeErrorCode = 'request_failed'): SafeErrorCode {
  if (error instanceof PreviewError) return error.code
  if (error instanceof PortRequestError && error.code === 'conflict') return 'conflict'
  return toSafeErrorCode(error, fallback)
}

function parseWorkflowId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > WORKFLOW_ID_CHARS ||
    !WORKFLOW_ID_RE.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseWorkflowHash(value: unknown): string {
  if (typeof value !== 'string' || !WORKFLOW_HASH_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseSuggestionId(value: unknown): string {
  if (typeof value !== 'string' || !SUGGESTION_ID_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseCopyId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.trim().length === 0 ||
    value.length > COPY_ID_MAX ||
    hasForbiddenControl(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value.trim()
}

function parsePlanId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.trim().length === 0 ||
    value.trim().length > PLAN_ID_MAX ||
    hasForbiddenControl(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value.trim()
}

function parseStepId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > STEP_ID_MAX ||
    hasForbiddenControl(value) ||
    value.trim() !== value
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseSessionIdField(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.trim().length === 0 ||
    value.length > 128 ||
    hasForbiddenControl(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value.trim()
}

function parseYamlText(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('missing_text')
  if (value.trim().length === 0) throw new PreviewError('empty_text')
  if (hasForbiddenMultiline(value)) throw new PreviewError('invalid_request')
  if (Buffer.byteLength(value, 'utf8') > WORKFLOW_FILE_BYTES) {
    throw new PreviewError('text_too_long')
  }
  return value
}

function parseHttpUrl(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > URL_MAX || hasForbiddenControl(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  let parsed: URL
  try {
    parsed = new URL(trimmed)
  } catch {
    throw new PreviewError('invalid_request')
  }
  if (parsed.protocol !== 'https:' && parsed.protocol !== 'http:') {
    throw new PreviewError('invalid_request')
  }
  if (parsed.username !== '' || parsed.password !== '') {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseAgentIdField(value: unknown): AgentId {
  if (typeof value !== 'string' || !isAgentId(value) || value === 'fake-agent') {
    throw new PreviewError('agent_unavailable')
  }
  if (!canRunWorkflowSteps(value)) throw new PreviewError('agent_unavailable')
  return value
}

function parseOptionalBoundedString(
  value: unknown,
  maxChars: number,
  allowNull: boolean,
): string | null {
  if (value === undefined || (allowNull && value === null)) return null
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  if (hasForbiddenControl(value)) throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (trimmed.length === 0) return null
  if (trimmed.length > maxChars) throw new PreviewError('text_too_long')
  return trimmed
}

function parseWorkflowPermissionModeField(
  value: unknown,
): WorkflowPermissionMode | 'inherit' | undefined {
  if (value === undefined) return undefined
  if (value === 'inherit' || isWorkflowPermissionMode(value)) return value
  throw new PreviewError('invalid_request')
}

function parseOptionalCircuitCap(value: unknown, max: number): number | null | undefined {
  if (value === undefined) return undefined
  if (value === null) return null
  if (typeof value !== 'number' || !Number.isInteger(value) || value < 1 || value > max) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parsePinPick(value: unknown): StepPick | null {
  if (value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  assertAllowedKeys(value, PIN_PICK_KEYS)
  const agentId = parseAgentIdField(value.agentId)
  const model = parseOptionalBoundedString(value.model, AUTO_MODEL_ID_CHARS, true)
  const effort = parseOptionalBoundedString(value.effort, EFFORT_MAX, true)
  let fast: boolean | undefined
  if (value.fast !== undefined) {
    if (typeof value.fast !== 'boolean') throw new PreviewError('invalid_request')
    fast = value.fast
  }
  let host: string | null | undefined
  if (value.host !== undefined) {
    host = parseOptionalBoundedString(value.host, STEP_HOST_CHARS, true)
  }
  let project: string | null | undefined
  if (value.project !== undefined) {
    project = parseOptionalBoundedString(value.project, 240, true)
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

function parseStepPicksMap(value: unknown): Record<string, StepPick> | undefined {
  if (value === undefined) return undefined
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length > MAX_WORKFLOW_STEPS) throw new PreviewError('invalid_request')
  const out: Record<string, StepPick> = {}
  for (const [key, pick] of entries) {
    const cleanKey = parseStepId(key)
    const parsed = parsePinPick(pick)
    if (parsed) out[cleanKey] = parsed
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
    const cleanKey = parseStepId(key)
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

function parseAutoPool(value: unknown): AutoModelCandidate[] | null {
  if (value === null) return null
  if (!Array.isArray(value) || value.length > MAX_AUTO_MODEL_POOL) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: AutoModelCandidate[] = []
  for (const item of value) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, new Set(['agentId', 'model']))
    const agentId = parseAgentIdField(item.agentId)
    const model = parseOptionalBoundedString(item.model, AUTO_MODEL_ID_CHARS, false)
    if (!model) throw new PreviewError('invalid_request')
    const key = `${agentId}\0${model}`
    if (!seen.has(key)) {
      seen.add(key)
      out.push({ agentId, model })
    }
  }
  return out
}

function parseStepModelPolicy(value: unknown): TaskStepModelPolicy | undefined {
  if (value === undefined) return undefined
  if (!isRecord(value) || typeof value.mode !== 'string') {
    throw new PreviewError('invalid_request')
  }
  if (value.mode === 'follow') {
    assertAllowedKeys(value, new Set(['mode', 'pick']))
    if (value.pick === undefined || value.pick === null) return { mode: 'follow' }
    const pick = parsePinPick(value.pick)
    if (!pick) throw new PreviewError('invalid_request')
    return { mode: 'follow', pick }
  }
  if (value.mode === 'auto') {
    assertAllowedKeys(value, new Set(['mode', 'pool']))
    if (value.pool === undefined) return { mode: 'auto' }
    return { mode: 'auto', pool: parseAutoPool(value.pool) }
  }
  if (value.mode === 'locked') {
    assertAllowedKeys(value, new Set(['mode', 'pick']))
    const pick = parsePinPick(value.pick)
    if (!pick) throw new PreviewError('invalid_request')
    return { mode: 'locked', pick }
  }
  throw new PreviewError('invalid_request')
}

function parseConfigOptions(value: unknown): Record<string, string | boolean> {
  if (value === undefined) return {}
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length > MAX_CONFIG_OPTIONS) throw new PreviewError('invalid_request')
  const out: Record<string, string | boolean> = {}
  for (const [k, v] of entries) {
    if (!k || k.length > MAX_OPTION_KEY_CHARS || hasForbiddenControl(k)) {
      throw new PreviewError('invalid_request')
    }
    if (typeof v === 'boolean') {
      out[k] = v
    } else if (
      typeof v === 'string' &&
      v.length <= MAX_OPTION_VALUE_CHARS &&
      !hasForbiddenControl(v)
    ) {
      out[k] = v
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  return out
}

function parseWorktreeChoice(value: unknown): TaskWorktreeChoice | undefined {
  if (value === undefined) return undefined
  if (value === false) return false
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  assertAllowedKeys(value, WORKTREE_KEYS)
  const base = parseOptionalBoundedString(value.base, MAX_WORKTREE_REF_CHARS, false)
  const branch = parseOptionalBoundedString(value.branch, MAX_WORKTREE_REF_CHARS, false)
  let repositories: string[] | undefined
  if (value.repositories !== undefined) {
    if (!Array.isArray(value.repositories) || value.repositories.length > MAX_REPOS) {
      throw new PreviewError('invalid_request')
    }
    repositories = value.repositories.map((item) => {
      const clean = parseOptionalBoundedString(item, 512, false)
      if (!clean) throw new PreviewError('invalid_request')
      return clean
    })
  }
  return {
    ...(base ? { base } : {}),
    ...(branch ? { branch } : {}),
    ...(repositories !== undefined ? { repositories } : {}),
  }
}

function projectAgentAvailability(
  state: unknown,
  signIn: unknown,
  credentialExpired: unknown,
): WireAgentAvailability {
  if (signIn === 'required' || credentialExpired === true) {
    return 'auth_required'
  }
  switch (state) {
    case 'ready':
      return 'available'
    case 'available':
      return signIn === 'signed-in' ? 'available' : 'unchecked'
    case 'unchecked':
      return 'unchecked'
    case 'missing':
    case 'not-installed':
      return 'missing'
    case 'auth_required':
      return 'auth_required'
    default:
      return 'unavailable'
  }
}

function projectAgent(raw: unknown): WireWorkflowAgent | null {
  if (!isRecord(raw)) return null
  const agent = raw as Partial<AgentStatus>
  if (typeof agent.id !== 'string' || !isAgentId(agent.id)) return null
  if (agent.id === 'fake-agent' || !canRunWorkflowSteps(agent.id)) return null
  if (agent.disabled === true || agent.hidden === true || agent.registered === false) return null
  const name = safeDisplay(agent.name, 80) || agent.id
  const harnessId =
    typeof agent.harnessId === 'string' && agent.harnessId.length > 0
      ? safeDisplay(agent.harnessId, 64)
      : harnessOf(agent.id)
  const byDefault = !(agent.account?.kind === 'api_key' || agent.apiKey?.set === true)
  return {
    id: agent.id,
    name,
    harnessId,
    state: projectAgentAvailability(agent.state, agent.signIn, agent.credentialExpired),
    allowedForAuto: byDefault,
    byDefaultForAuto: byDefault,
    models: [],
    efforts: [],
    needsRead: false,
  }
}

function projectProject(raw: unknown): WireWorkflowProject | null {
  if (!isRecord(raw)) return null
  const project = raw as Partial<Project>
  if (typeof project.path !== 'string' || project.path.trim().length === 0) return null
  if (hasForbiddenControl(project.path)) return null
  if (project.archivedAt !== null && project.archivedAt !== undefined) return null
  const name = safeDisplay(project.name, 100) || path.basename(project.path) || project.path
  return {
    path: project.path,
    name,
    missing: project.missing === true,
  }
}

function projectProblems(raw: unknown): WireWorkflowProblem[] {
  if (!Array.isArray(raw)) return []
  const out: WireWorkflowProblem[] = []
  for (const item of raw) {
    if (out.length >= MAX_PROBLEMS) break
    if (!isRecord(item)) continue
    const at = safeDisplay(item.at, MAX_PROBLEM_AT_CHARS) || 'workflow'
    const message = safeDisplay(item.message, MAX_PROBLEM_MSG_CHARS)
    if (message.length > 0) out.push({ at, message })
  }
  return out
}

function projectStepPin(raw: unknown): WireStepPin | null {
  if (!isRecord(raw)) return null
  if (typeof raw.agentId !== 'string' || !isAgentId(raw.agentId)) return null
  const model = typeof raw.model === 'string' ? safeDisplay(raw.model, AUTO_MODEL_ID_CHARS) : ''
  const effort = typeof raw.effort === 'string' ? safeDisplay(raw.effort, EFFORT_MAX) : ''
  const host = typeof raw.host === 'string' ? safeDisplay(raw.host, STEP_HOST_CHARS) : ''
  const project = typeof raw.project === 'string' ? safeDisplay(raw.project, 240) : ''
  const permissionMode =
    typeof raw.permissionMode === 'string' && isWorkflowPermissionMode(raw.permissionMode)
      ? raw.permissionMode
      : null
  return {
    agentId: raw.agentId,
    model: model.length > 0 ? model : null,
    effort: effort.length > 0 ? effort : null,
    ...(typeof raw.fast === 'boolean' ? { fast: raw.fast } : {}),
    ...(host.length > 0 ? { host } : {}),
    ...(project.length > 0 ? { project } : {}),
    ...(permissionMode !== null ? { permissionMode } : {}),
  }
}

function projectStepMode(
  raw: Record<string, unknown>,
  by: 'agent' | 'you',
  youReview: boolean,
): StepMode {
  if (typeof raw.mode === 'string' && VALID_STEP_MODES.has(raw.mode)) {
    return raw.mode as StepMode
  }
  if (by === 'you') return 'input'
  if (raw.interactive === true) return 'collab'
  if (youReview) return 'review'
  return 'auto'
}

function projectSteps(
  rawWorkflow: Record<string, unknown> | null,
  rawPins: Record<string, unknown>,
): WireWorkflowStep[] {
  const steps: WireWorkflowStep[] = []
  if (!rawWorkflow || !Array.isArray(rawWorkflow.steps)) return steps
  for (const rawStep of rawWorkflow.steps) {
    if (steps.length >= MAX_WORKFLOW_STEPS) break
    if (!isRecord(rawStep) || typeof rawStep.id !== 'string') continue
    const id = safeDisplay(rawStep.id, STEP_ID_MAX)
    if (!id) continue
    const by: 'agent' | 'you' = rawStep.by === 'you' ? 'you' : 'agent'
    const handIn: 'document' | 'outcome' | 'note' =
      rawStep.handIn === 'document' || rawStep.handIn === 'outcome' ? rawStep.handIn : 'note'
    const youReview = rawStep.youReview === true
    const mode = projectStepMode(rawStep, by, youReview)
    const outcomes: WireWorkflowOutcome[] = []
    if (Array.isArray(rawStep.outcomes)) {
      for (const rawOutcome of rawStep.outcomes) {
        if (!isRecord(rawOutcome)) continue
        const name = safeDisplay(rawOutcome.name, 80)
        if (!name) continue
        const to = Array.isArray(rawOutcome.to)
          ? rawOutcome.to
              .filter((t): t is string => typeof t === 'string')
              .map((t) => safeDisplay(t, STEP_ID_MAX))
              .filter(Boolean)
          : []
        const end =
          rawOutcome.end === 'done' || rawOutcome.end === 'dropped' ? rawOutcome.end : null
        outcomes.push({ name, to, end })
      }
    }
    const role = typeof rawStep.role === 'string' ? safeDisplay(rawStep.role, 80) || null : null
    const host =
      typeof rawStep.host === 'string' ? safeDisplay(rawStep.host, STEP_HOST_CHARS) || null : null
    const reviewOf = Array.isArray(rawStep.reviewOf)
      ? rawStep.reviewOf
          .filter((item): item is string => typeof item === 'string')
          .map((item) => safeDisplay(item, STEP_ID_MAX))
          .filter(Boolean)
      : []
    const hint = typeof rawStep.hint === 'string' ? safeDisplay(rawStep.hint, 200) || null : null
    const pin = by === 'agent' ? projectStepPin(rawPins[id]) : null
    steps.push({
      id,
      name: safeDisplay(rawStep.name, 100) || id,
      mode,
      by,
      handIn,
      youReview,
      role,
      host,
      reviewOf,
      hint,
      outcomes,
      pin,
    })
  }
  return steps
}

function projectPendingSummary(raw: unknown): WirePendingVersionSummary | null {
  if (!isRecord(raw)) return null
  if (typeof raw.hash !== 'string' || !WORKFLOW_HASH_RE.test(raw.hash)) return null
  const at = optTimestamp(raw.at) ?? 0
  const version = typeof raw.version === 'string' ? safeDisplay(raw.version, 64) || null : null
  return {
    hash: raw.hash,
    version,
    at,
    edited: raw.edited === true,
    keepable: raw.keepable === true,
  }
}

function projectPendingRead(
  raw: unknown,
  currentEntry?: Partial<WireWorkflowEntry>,
): WirePendingVersionRead | null {
  const summary = projectPendingSummary(raw)
  if (!summary || !isRecord(raw)) return null
  const problems = projectProblems(raw.problems)
  const rawWorkflow = isRecord(raw.workflow) ? raw.workflow : null
  const steps = projectSteps(rawWorkflow, {})
  const diffSummary =
    currentEntry && isWorkflowObject(rawWorkflow)
      ? buildReviewSummary(
          {
            ...currentEntry,
            approval: 'changed',
            workflow: rawWorkflow,
          },
          isWorkflowObject(currentEntry.workflow) ? { workflow: currentEntry.workflow } : null,
        )
      : null
  const rawText = raw.text
  if (
    typeof rawText !== 'string' ||
    rawText.trim().length === 0 ||
    hasForbiddenMultiline(rawText)
  ) {
    return {
      ...summary,
      text: null,
      reviewable: false,
      reviewBlockedReason: 'unreadable',
      problems,
      stepCount: steps.length,
      steps,
      diffSummary,
    }
  }
  const byteLen = Buffer.byteLength(rawText, 'utf8')
  if (byteLen > MAX_REVIEW_YAML_BYTES || byteLen > WORKFLOW_FILE_BYTES) {
    return {
      ...summary,
      text: null,
      reviewable: false,
      reviewBlockedReason: 'truncated',
      problems,
      stepCount: steps.length,
      steps,
      diffSummary,
    }
  }
  if (sha256Hex(rawText) !== summary.hash) {
    return {
      ...summary,
      text: rawText,
      reviewable: false,
      reviewBlockedReason: 'hash_mismatch',
      problems,
      stepCount: steps.length,
      steps,
      diffSummary,
    }
  }
  if (problems.length > 0 || !isWorkflowObject(rawWorkflow)) {
    return {
      ...summary,
      text: rawText,
      reviewable: false,
      reviewBlockedReason: 'invalid',
      problems,
      stepCount: steps.length,
      steps,
      diffSummary,
    }
  }
  return {
    ...summary,
    text: rawText,
    reviewable: true,
    reviewBlockedReason: null,
    problems,
    stepCount: steps.length,
    steps,
    diffSummary,
  }
}

function projectWorkflowEntry(raw: unknown): WireWorkflowItem | null {
  if (!isRecord(raw)) return null
  const entry = raw as Partial<WireWorkflowEntry> & Record<string, unknown>
  if (typeof entry.id !== 'string' || !WORKFLOW_ID_RE.test(entry.id)) return null
  if (typeof entry.source !== 'string' || !VALID_SOURCES.has(entry.source)) return null
  if (typeof entry.approval !== 'string' || !VALID_APPROVALS.has(entry.approval)) return null

  const rawProblems = Array.isArray(entry.problems) ? entry.problems : []
  const problems = projectProblems(rawProblems)
  const rawWorkflow = isRecord(entry.workflow) ? entry.workflow : null
  const rawPins = isRecord(entry.pins) ? entry.pins : {}
  const steps = projectSteps(rawWorkflow, rawPins)

  const origin =
    entry.origin && isRecord(entry.origin) ? (entry.origin as Record<string, unknown>) : null
  const originKind =
    origin && typeof origin.kind === 'string' ? safeDisplay(origin.kind, 32) || null : null
  const isPlugin = entry.source === 'plugin' || originKind === 'plugin'
  const readOnly = isPlugin || entry.source === LEGACY_OFFICIAL
  // Matches upstream library.remove: every non-plugin, non-legacy-official workflow is removable.
  const removable = !readOnly
  const pluginName =
    originKind === 'plugin' && origin && typeof origin.plugin === 'string'
      ? safeDisplay(origin.plugin, 80) || null
      : null
  const communityListingId =
    originKind === 'community' && origin && typeof origin.listingId === 'string'
      ? safeDisplay(origin.listingId, LISTING_ID_MAX) || null
      : null
  const communityHandle =
    originKind === 'community' && origin && typeof origin.handle === 'string'
      ? safeDisplay(origin.handle, 80) || null
      : null
  const communityVersion =
    originKind === 'community' && origin && typeof origin.version === 'string'
      ? safeDisplay(origin.version, 64) || null
      : null
  const githubUrl =
    originKind === 'github' && origin && typeof origin.url === 'string'
      ? safeDisplay(origin.url, URL_MAX) || null
      : null
  const fileName =
    originKind === 'file' && origin && typeof origin.name === 'string'
      ? safeDisplay(origin.name, FILE_NAME_MAX) || null
      : null

  const enabled = entry.enabled !== false
  const approval = entry.approval as WireWorkflowItem['approval']
  const usable = usableWorkflow({
    workflow: rawWorkflow as WireWorkflowEntry['workflow'],
    problems: rawProblems as WorkflowProblem[],
    approval,
    enabled,
  })

  const name =
    safeDisplay(rawWorkflow?.name, MAX_DISPLAY_CHARS) ||
    safeDisplay(entry.name, MAX_DISPLAY_CHARS) ||
    entry.id
  const shortName =
    typeof rawWorkflow?.shortName === 'string'
      ? safeDisplay(rawWorkflow.shortName, 40) || null
      : null
  const description = safeDisplay(rawWorkflow?.description, MAX_DESC_CHARS)
  const when =
    typeof rawWorkflow?.when === 'string'
      ? safeDisplay(rawWorkflow.when, MAX_DESC_CHARS) || null
      : null
  const format =
    typeof rawWorkflow?.format === 'number' && Number.isInteger(rawWorkflow.format)
      ? rawWorkflow.format
      : null
  const pending = projectPendingSummary(entry.pending)
  const hash =
    typeof entry.hash === 'string' && WORKFLOW_HASH_RE.test(entry.hash) ? entry.hash : null

  return {
    id: entry.id,
    name,
    shortName,
    description,
    when,
    format,
    source: entry.source,
    originKind,
    communityListingId,
    communityHandle,
    communityVersion,
    githubUrl,
    fileName,
    readOnly,
    removable,
    pluginName,
    hash,
    approval,
    enabled,
    usable,
    edited: entry.edited === true,
    kept: Boolean(entry.kept),
    pending,
    stepCount: steps.length,
    sendBackLimit: optPositiveInt(rawWorkflow?.sendBackLimit),
    maxRounds: optPositiveInt(rawWorkflow?.maxRounds),
    maxDurationMinutes: optPositiveInt(rawWorkflow?.maxDurationMinutes),
    problems,
    steps,
    addedAt: optTimestamp(entry.addedAt),
    approvedAt: optTimestamp(entry.approvedAt),
    changedAt: optTimestamp(entry.changedAt),
  }
}

function isWorkflowObject(value: unknown): value is Workflow {
  return isRecord(value) && Array.isArray(value.steps) && typeof value.name === 'string'
}

function buildReviewSummary(
  entry: Partial<WireWorkflowEntry>,
  approved: Partial<ApprovedWorkflow> | null,
): WireReviewSummary {
  const mcpSet = new Set<string>()
  const skillSet = new Set<string>()
  const hostSet = new Set<string>()
  let agentStepCount = 0
  let humanGateCount = 0

  const currentWorkflow = isWorkflowObject(entry.workflow) ? entry.workflow : null
  if (currentWorkflow) {
    for (const step of currentWorkflow.steps) {
      if (!isRecord(step)) continue
      const by = step.by === 'you' ? 'you' : 'agent'
      if (by === 'agent') agentStepCount++
      if (by === 'you' || step.youReview === true) humanGateCount++
      const tools = isRecord(step.tools) ? step.tools : null
      if (tools && Array.isArray(tools.mcp)) {
        for (const item of tools.mcp) {
          const clean = safeDisplay(item, 80)
          if (clean) mcpSet.add(clean)
        }
      }
      if (tools && Array.isArray(tools.skills)) {
        for (const item of tools.skills) {
          const clean = safeDisplay(item, 80)
          if (clean) skillSet.add(clean)
        }
      }
      if (typeof step.host === 'string' && !isLocalHostAlias(step.host)) {
        const cleanHost = safeDisplay(step.host, 80)
        if (cleanHost) hostSet.add(cleanHost)
      }
    }
  }

  const changed = entry.approval === 'changed'
  const prevWorkflow = approved && isWorkflowObject(approved.workflow) ? approved.workflow : null
  let hasBaseline = false
  let riskFlags: string[] = []
  let metaChanged: string[] = []
  let stepsAdded: string[] = []
  let stepsRemoved: string[] = []
  let stepsModified: string[] = []
  let toolsAddedMcp: string[] = []
  let toolsAddedSkills: string[] = []
  let pinsKept: string[] = []
  let pinsDropped: string[] = []

  if (changed && currentWorkflow && prevWorkflow) {
    const diff = diffWorkflows(
      prevWorkflow,
      currentWorkflow,
      isRecord(entry.pins) ? entry.pins : {},
    )
    hasBaseline = diff.hasBaseline
    riskFlags = [...diff.riskFlags]
    metaChanged = [...diff.metaChanged]
    stepsAdded = diff.stepsAdded.map((s) => safeDisplay(s.id, STEP_ID_MAX)).filter(Boolean)
    stepsRemoved = diff.stepsRemoved.map((s) => safeDisplay(s.id, STEP_ID_MAX)).filter(Boolean)
    stepsModified = diff.stepsModified.map((s) => safeDisplay(s.id, STEP_ID_MAX)).filter(Boolean)
    toolsAddedMcp = diff.toolsAdded.mcp.map((s) => safeDisplay(s, 80)).filter(Boolean)
    toolsAddedSkills = diff.toolsAdded.skills.map((s) => safeDisplay(s, 80)).filter(Boolean)
    pinsKept = diff.pinsKept.map((s) => safeDisplay(s, STEP_ID_MAX)).filter(Boolean)
    pinsDropped = diff.pinsDropped.map((s) => safeDisplay(s, STEP_ID_MAX)).filter(Boolean)
  }

  return {
    mcpTools: [...mcpSet].sort(),
    skills: [...skillSet].sort(),
    remoteHosts: [...hostSet].sort(),
    agentStepCount,
    humanGateCount,
    changed,
    hasBaseline,
    riskFlags,
    metaChanged,
    stepsAdded,
    stepsRemoved,
    stepsModified,
    toolsAddedMcp,
    toolsAddedSkills,
    pinsKept,
    pinsDropped,
  }
}

function evaluateReviewRead(
  rawEntry: Partial<WireWorkflowEntry>,
  rawText: unknown,
  workflow: WireWorkflowItem,
): {
  text: string | null
  reviewHash: string | null
  reviewable: boolean
  reviewBlockedReason: ReviewBlockedReason | null
} {
  if (typeof rawText !== 'string' || rawText.trim().length === 0) {
    return { text: null, reviewHash: null, reviewable: false, reviewBlockedReason: 'unreadable' }
  }
  if (hasForbiddenMultiline(rawText)) {
    return { text: null, reviewHash: null, reviewable: false, reviewBlockedReason: 'unreadable' }
  }
  const byteLen = Buffer.byteLength(rawText, 'utf8')
  if (byteLen > MAX_REVIEW_YAML_BYTES || byteLen > WORKFLOW_FILE_BYTES) {
    return { text: null, reviewHash: null, reviewable: false, reviewBlockedReason: 'truncated' }
  }
  const entryHash =
    typeof rawEntry.hash === 'string' && WORKFLOW_HASH_RE.test(rawEntry.hash) ? rawEntry.hash : null
  if (!entryHash || sha256Hex(rawText) !== entryHash) {
    return {
      text: rawText,
      reviewHash: null,
      reviewable: false,
      reviewBlockedReason: 'hash_mismatch',
    }
  }
  if (workflow.problems.length > 0 || !isWorkflowObject(rawEntry.workflow)) {
    return { text: rawText, reviewHash: null, reviewable: false, reviewBlockedReason: 'invalid' }
  }
  return {
    text: rawText,
    reviewHash: entryHash,
    reviewable: true,
    reviewBlockedReason: null,
  }
}

function projectRoleCheckSteps(raw: unknown): WireRoleCheckStep[] {
  if (!Array.isArray(raw)) return []
  const out: WireRoleCheckStep[] = []
  for (const item of raw) {
    if (!isRecord(item)) continue
    const id = safeDisplay(item.id, STEP_ID_MAX)
    if (!id) continue
    const hostId = typeof item.hostId === 'string' ? safeDisplay(item.hostId, 128) || null : null
    const host =
      typeof item.host === 'string' ? safeDisplay(item.host, STEP_HOST_CHARS) || null : null
    out.push({ id, hostId, host })
  }
  return out
}

function projectRoleCheck(raw: unknown): WireRoleCheck {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const missing: WireMissingRole[] = []
  if (Array.isArray(raw.missing)) {
    for (const item of raw.missing) {
      if (!isRecord(item)) continue
      const role = safeDisplay(item.role, 80)
      if (!role) continue
      const roles: { ref: string; title: string }[] = []
      if (Array.isArray(item.roles)) {
        for (const r of item.roles) {
          if (!isRecord(r)) continue
          const ref = safeDisplay(r.ref, 80)
          const title = safeDisplay(r.title, MAX_DISPLAY_CHARS) || ref
          if (ref) roles.push({ ref, title })
        }
      }
      const sameNameAgent =
        typeof item.sameNameAgent === 'string' ? safeDisplay(item.sameNameAgent, 80) || null : null
      missing.push({
        role,
        steps: projectRoleCheckSteps(item.steps),
        roles,
        sameNameAgent,
      })
    }
  }
  const unchecked: WireUncheckedRoles[] = []
  if (Array.isArray(raw.unchecked)) {
    for (const item of raw.unchecked) {
      if (!isRecord(item)) continue
      const why =
        item.why === 'offline' || item.why === 'unsupported' || item.why === 'failed'
          ? item.why
          : 'failed'
      const host =
        typeof item.host === 'string' ? safeDisplay(item.host, STEP_HOST_CHARS) || null : null
      unchecked.push({
        host,
        why,
        steps: projectRoleCheckSteps(item.steps),
      })
    }
  }
  return { missing, unchecked }
}

function projectSuggestion(raw: unknown): WireWorkflowSuggestion | null {
  if (!isRecord(raw)) return null
  const s = raw as Partial<WorkflowSuggestion>
  if (typeof s.id !== 'string' || !SUGGESTION_ID_RE.test(s.id)) return null
  if (typeof s.sessionId !== 'string' || !s.sessionId.trim() || hasForbiddenControl(s.sessionId)) {
    return null
  }
  const purpose = s.purpose === 'save' ? 'save' : 'start'
  const rawSource = isRecord(s.source) ? (s.source as Record<string, unknown>) : null
  const sourceKind =
    rawSource?.kind === 'marketplace' || rawSource?.kind === 'draft' ? rawSource.kind : 'library'
  const workflowId =
    sourceKind === 'library' && rawSource && typeof rawSource.workflowId === 'string'
      ? safeDisplay(rawSource.workflowId, WORKFLOW_ID_CHARS) || null
      : null
  const rawWorkflow = isRecord(s.workflow) ? (s.workflow as Record<string, unknown>) : null
  const steps = projectSteps(rawWorkflow, {})
  const workflowName = safeDisplay(rawWorkflow?.name, MAX_DISPLAY_CHARS) || s.id
  const workflowDescription = safeDisplay(rawWorkflow?.description, MAX_DESC_CHARS)
  const hash = typeof s.hash === 'string' && WORKFLOW_HASH_RE.test(s.hash) ? s.hash : ''
  const agentId = typeof s.agentId === 'string' && isAgentId(s.agentId) ? s.agentId : ''
  if (!hash || !agentId) return null

  const tools: WireSuggestedTool[] = []
  if (Array.isArray(s.tools)) {
    for (const t of s.tools) {
      if (!isRecord(t)) continue
      const kind = t.kind === 'skill' ? 'skill' : 'mcp'
      const ref = safeDisplay(t.ref, 120)
      if (!ref) continue
      const title = safeDisplay(t.title, MAX_DISPLAY_CHARS) || ref
      const description =
        typeof t.description === 'string'
          ? safeDisplay(t.description, MAX_DESC_CHARS) || null
          : null
      const setup = t.setup === 'sign-in' || t.setup === 'keys' ? t.setup : 'none'
      tools.push({ kind, ref, title, description, setup })
    }
  }

  const rawFacts: Record<string, unknown> = isRecord(s.facts)
    ? (s.facts as unknown as Record<string, unknown>)
    : {}
  const rawAnswer: Record<string, unknown> = isRecord(s.answer)
    ? (s.answer as unknown as Record<string, unknown>)
    : { kind: 'waiting' }
  const answerKind =
    typeof rawAnswer.kind === 'string' ? safeDisplay(rawAnswer.kind, 32) : 'waiting'
  const startedTaskId =
    answerKind === 'started' && typeof rawAnswer.taskId === 'string'
      ? safeDisplay(rawAnswer.taskId, 64) || null
      : null
  const savedWorkflowId =
    answerKind === 'saved' && typeof rawAnswer.workflowId === 'string'
      ? safeDisplay(rawAnswer.workflowId, WORKFLOW_ID_CHARS) || null
      : null
  const revokedReason =
    answerKind === 'revoked' && typeof rawAnswer.reason === 'string'
      ? safeDisplay(rawAnswer.reason, REASON_MAX) || null
      : null

  return {
    id: s.id,
    sessionId: s.sessionId,
    purpose,
    sourceKind,
    workflowId,
    workflowName,
    workflowDescription,
    stepCount: steps.length,
    steps,
    hash,
    approves: s.approves === true,
    task:
      typeof s.task === 'string' && !hasForbiddenMultiline(s.task)
        ? s.task.slice(0, TASK_TEXT_CHARS)
        : '',
    title: typeof s.title === 'string' ? safeDisplay(s.title, TASK_TITLE_CHARS) || null : null,
    agentId,
    tools,
    facts: {
      pastMs: optTimestamp(rawFacts.pastMs),
      runs:
        typeof rawFacts.runs === 'number' &&
        Number.isSafeInteger(rawFacts.runs) &&
        rawFacts.runs >= 0
          ? rawFacts.runs
          : 0,
      worktree: typeof rawFacts.worktree === 'boolean' ? rawFacts.worktree : null,
    },
    answerKind,
    startedTaskId,
    savedWorkflowId,
    revokedReason,
    createdAt: optTimestamp(s.createdAt) ?? 0,
  }
}

function buildCopyName(baseName: string, isZh: boolean): string {
  const suffix = isZh ? '（副本）' : ' (Copy)'
  const clean = safeDisplay(baseName, WORKFLOW_NAME_CHARS) || (isZh ? '工作流' : 'Workflow')
  const maxBase = Math.max(1, WORKFLOW_NAME_CHARS - suffix.length)
  return `${clean.slice(0, maxBase).trim()}${suffix}`
}

export class WorkflowsService {
  private closed = false
  private knownWorkflows = new Map<string, TrackedWorkflow>()

  constructor(private readonly context: ServiceContext) {}

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)
    switch (req.action) {
      case 'list':
        return { action: 'list', ...(await this.fetchLibrarySnapshot()) }
      case 'options':
        return { action: 'options', ...(await this.fetchOptions(req.prepare)) }
      case 'read':
        return this.readWorkflow(req.workflowId)
      case 'validate':
        return this.validateDraft(req.text)
      case 'editAst':
        return this.editAstDraft(req)
      case 'add':
        return this.addWorkflow(req.source)
      case 'save':
        return this.saveWorkflow(req.workflowId, req.text, req.approve)
      case 'plan':
        return this.planWorkflow(req)
      case 'cancelPlan':
        return this.cancelPlan(req.planId)
      case 'update':
        return this.updateWorkflow(req.workflowId)
      case 'approve':
        return this.approveWorkflow(req.workflowId, req.hash)
      case 'keepMine':
        return this.keepMyWorkflow(req.workflowId, req.hash)
      case 'undoApprove':
        return this.undoApproveWorkflow(req.workflowId, req.copyId)
      case 'duplicate':
        return this.duplicateWorkflow(req.workflowId, req.approve)
      case 'remove':
        return this.removeWorkflow(req.workflowId)
      case 'setEnabled':
        return this.setWorkflowEnabled(req.workflowId, req.enabled)
      case 'pin':
        return this.pinWorkflowStep(req.workflowId, req.stepId, req.pick)
      case 'checkRoles':
        return this.checkRoles(req)
      case 'start':
        return this.startTask(id, req)
      case 'suggestions':
        return this.listSuggestions(req.sessionId)
      case 'suggestionFile':
        return this.readSuggestionFile(req.id)
      case 'answerSuggestion':
        return this.answerSuggestion(req)
      case 'communityWorkflow':
        return this.readCommunityWorkflow(req.id)
      case 'addCommunityWorkflow':
        return this.addCommunityWorkflow(req.id, req.approve, req.update)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'workflows.changed') {
      this.context.emit(0, { event: 'changed' })
      return
    }
    if (event.type === 'workflows.suggestion') {
      const suggestion = projectSuggestion((event as { suggestion?: unknown }).suggestion)
      if (suggestion) {
        this.context.emit(0, { event: 'suggestion', suggestion })
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.knownWorkflows.clear()
  }

  private trackWorkflow(item: WireWorkflowItem): void {
    const agentStepIds = new Set<string>()
    for (const step of item.steps) {
      if (step.by === 'agent') agentStepIds.add(step.id)
    }
    this.knownWorkflows.set(item.id, {
      id: item.id,
      readOnly: item.readOnly,
      removable: item.removable,
      usable: item.usable,
      originKind: item.originKind,
      communityListingId: item.communityListingId,
      communityVersion: item.communityVersion,
      agentStepIds,
    })
  }

  private parseRequest(data: unknown): ParsedRequest {
    if (!isRecord(data)) throw new PreviewError('invalid_request')
    const action = data.action
    if (typeof action !== 'string') throw new PreviewError('invalid_request')

    switch (action) {
      case 'list': {
        assertAllowedKeys(data, LIST_KEYS)
        return { action: 'list' }
      }
      case 'options': {
        assertAllowedKeys(data, OPTIONS_KEYS)
        let prepare: AgentId[] | undefined
        if (data.prepare !== undefined) {
          if (
            !Array.isArray(data.prepare) ||
            data.prepare.length === 0 ||
            data.prepare.length > 16
          ) {
            throw new PreviewError('invalid_request')
          }
          const seen = new Set<AgentId>()
          prepare = []
          for (const rawId of data.prepare) {
            const aid = parseAgentIdField(rawId)
            if (seen.has(aid)) throw new PreviewError('invalid_request')
            seen.add(aid)
            prepare.push(aid)
          }
        }
        return { action: 'options', ...(prepare !== undefined ? { prepare } : {}) }
      }
      case 'read': {
        assertAllowedKeys(data, READ_KEYS)
        return { action: 'read', workflowId: parseWorkflowId(data.workflowId) }
      }
      case 'validate': {
        assertAllowedKeys(data, VALIDATE_KEYS)
        return { action: 'validate', text: parseYamlText(data.text) }
      }
      case 'editAst': {
        assertAllowedKeys(data, EDIT_AST_KEYS)
        const text = parseYamlText(data.text)
        const op = data.op
        if (
          op !== 'addStep' &&
          op !== 'addParallelSplit' &&
          op !== 'moveStep' &&
          op !== 'removeStep' &&
          op !== 'upgradeToV2' &&
          op !== 'patchStep' &&
          op !== 'patchMeta' &&
          op !== 'connectSteps'
        ) {
          throw new PreviewError('invalid_request')
        }
        const stepId = data.stepId === undefined ? undefined : parseStepId(data.stepId)
        let mode: StepMode | undefined
        if (data.mode !== undefined) {
          if (
            typeof data.mode !== 'string' ||
            !(STEP_MODES as readonly string[]).includes(data.mode)
          ) {
            throw new PreviewError('invalid_request')
          }
          mode = data.mode as StepMode
        }
        let direction: -1 | 1 | undefined
        if (data.direction !== undefined) {
          if (data.direction !== -1 && data.direction !== 1) {
            throw new PreviewError('invalid_request')
          }
          direction = data.direction
        }
        const name =
          data.name === undefined
            ? undefined
            : (parseOptionalBoundedString(data.name, WORKFLOW_NAME_CHARS, false) ?? undefined)
        let targetNodeId: string | undefined
        if (data.targetNodeId !== undefined) {
          if (typeof data.targetNodeId !== 'string') throw new PreviewError('invalid_request')
          const trimmed = data.targetNodeId.trim()
          if (trimmed === 'end:done' || trimmed === 'end:dropped') {
            targetNodeId = trimmed
          } else {
            targetNodeId = parseStepId(trimmed)
          }
        }
        let stepPatch: Partial<WorkflowAstStep> | undefined
        if (data.stepPatch !== undefined) {
          if (!isRecord(data.stepPatch)) throw new PreviewError('invalid_request')
          assertAllowedKeys(data.stepPatch, STEP_PATCH_KEYS)
          const parsed: Partial<WorkflowAstStep> = {}
          if (data.stepPatch.id !== undefined) {
            parsed.id = parseStepId(data.stepPatch.id)
          }
          if (data.stepPatch.name !== undefined) {
            if (
              typeof data.stepPatch.name !== 'string' ||
              hasForbiddenControl(data.stepPatch.name) ||
              data.stepPatch.name.length > WORKFLOW_NAME_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.name = data.stepPatch.name
          }
          if (data.stepPatch.mode !== undefined) {
            if (
              typeof data.stepPatch.mode !== 'string' ||
              !(STEP_MODES as readonly string[]).includes(data.stepPatch.mode)
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.mode = data.stepPatch.mode as StepMode
          }
          if (data.stepPatch.output !== undefined) {
            if (data.stepPatch.output !== 'note' && data.stepPatch.output !== 'document') {
              throw new PreviewError('invalid_request')
            }
            parsed.output = data.stepPatch.output
          }
          if (data.stepPatch.prompt !== undefined) {
            if (
              typeof data.stepPatch.prompt !== 'string' ||
              hasForbiddenMultiline(data.stepPatch.prompt) ||
              data.stepPatch.prompt.length > TASK_TEXT_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.prompt = data.stepPatch.prompt
          }
          if (data.stepPatch.role !== undefined) {
            if (
              typeof data.stepPatch.role !== 'string' ||
              hasForbiddenControl(data.stepPatch.role) ||
              data.stepPatch.role.length > MAX_DISPLAY_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.role = data.stepPatch.role
          }
          if (data.stepPatch.host !== undefined) {
            if (
              typeof data.stepPatch.host !== 'string' ||
              hasForbiddenControl(data.stepPatch.host) ||
              data.stepPatch.host.length > STEP_HOST_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.host = data.stepPatch.host
          }
          if (data.stepPatch.project !== undefined) {
            if (
              typeof data.stepPatch.project !== 'string' ||
              hasForbiddenControl(data.stepPatch.project) ||
              data.stepPatch.project.length > MAX_DESC_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.project = data.stepPatch.project
          }
          if (data.stepPatch.hint !== undefined) {
            if (
              typeof data.stepPatch.hint !== 'string' ||
              hasForbiddenControl(data.stepPatch.hint) ||
              data.stepPatch.hint.length > MAX_DISPLAY_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.hint = data.stepPatch.hint
          }
          if (data.stepPatch.youReview !== undefined) {
            if (typeof data.stepPatch.youReview !== 'boolean') {
              throw new PreviewError('invalid_request')
            }
            parsed.youReview = data.stepPatch.youReview
          }
          if (data.stepPatch.tools !== undefined) {
            if (!isRecord(data.stepPatch.tools)) throw new PreviewError('invalid_request')
            assertAllowedKeys(data.stepPatch.tools, AST_TOOLS_KEYS)
            const parseTags = (raw: unknown): string[] => {
              if (!Array.isArray(raw) || raw.length > 32) {
                throw new PreviewError('invalid_request')
              }
              const out: string[] = []
              for (const item of raw) {
                if (typeof item !== 'string' || hasForbiddenControl(item)) {
                  throw new PreviewError('invalid_request')
                }
                const trimmed = item.trim()
                if (!trimmed || trimmed.length > 120) throw new PreviewError('invalid_request')
                if (!out.includes(trimmed)) out.push(trimmed)
              }
              return out
            }
            parsed.tools = {
              mcp:
                data.stepPatch.tools.mcp !== undefined ? parseTags(data.stepPatch.tools.mcp) : [],
              skills:
                data.stepPatch.tools.skills !== undefined
                  ? parseTags(data.stepPatch.tools.skills)
                  : [],
            }
          }
          if (data.stepPatch.outcomes !== undefined) {
            if (
              !Array.isArray(data.stepPatch.outcomes) ||
              data.stepPatch.outcomes.length === 0 ||
              data.stepPatch.outcomes.length > 16
            ) {
              throw new PreviewError('invalid_request')
            }
            const outcomes: WorkflowAstOutcome[] = []
            for (const item of data.stepPatch.outcomes) {
              if (!isRecord(item)) throw new PreviewError('invalid_request')
              assertAllowedKeys(item, AST_OUTCOME_KEYS)
              if (
                typeof item.name !== 'string' ||
                hasForbiddenControl(item.name) ||
                item.name.trim().length === 0 ||
                item.name.length > 80
              ) {
                throw new PreviewError('invalid_request')
              }
              if (!Array.isArray(item.to) || item.to.length > MAX_WORKFLOW_STEPS) {
                throw new PreviewError('invalid_request')
              }
              const to = item.to.map((target) => parseStepId(target))
              let end: TaskEnd | null = null
              if (item.end !== undefined && item.end !== null) {
                if (item.end !== 'done' && item.end !== 'dropped') {
                  throw new PreviewError('invalid_request')
                }
                end = item.end
              }
              let limit: number | null = null
              if (item.limit !== undefined && item.limit !== null) {
                if (
                  typeof item.limit !== 'number' ||
                  !Number.isInteger(item.limit) ||
                  item.limit < 1 ||
                  item.limit > 20
                ) {
                  throw new PreviewError('invalid_request')
                }
                limit = item.limit
              }
              outcomes.push({ name: item.name.trim(), to, end, limit })
            }
            parsed.outcomes = outcomes
          }
          stepPatch = parsed
        }
        let metaPatch: WorkflowAstMetaPatch | undefined
        if (data.metaPatch !== undefined) {
          if (!isRecord(data.metaPatch)) throw new PreviewError('invalid_request')
          assertAllowedKeys(data.metaPatch, META_PATCH_KEYS)
          const parsed: WorkflowAstMetaPatch = {}
          if (data.metaPatch.name !== undefined) {
            if (
              typeof data.metaPatch.name !== 'string' ||
              hasForbiddenControl(data.metaPatch.name) ||
              data.metaPatch.name.length > WORKFLOW_NAME_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.name = data.metaPatch.name
          }
          if (data.metaPatch.shortName !== undefined) {
            if (
              typeof data.metaPatch.shortName !== 'string' ||
              hasForbiddenControl(data.metaPatch.shortName) ||
              data.metaPatch.shortName.length > 40
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.shortName = data.metaPatch.shortName
          }
          if (data.metaPatch.description !== undefined) {
            if (
              typeof data.metaPatch.description !== 'string' ||
              hasForbiddenMultiline(data.metaPatch.description) ||
              data.metaPatch.description.length > MAX_DESC_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.description = data.metaPatch.description
          }
          if (data.metaPatch.when !== undefined) {
            if (
              typeof data.metaPatch.when !== 'string' ||
              hasForbiddenMultiline(data.metaPatch.when) ||
              data.metaPatch.when.length > MAX_DESC_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.when = data.metaPatch.when
          }
          if (data.metaPatch.sendBackLimit !== undefined) {
            if (
              typeof data.metaPatch.sendBackLimit !== 'number' ||
              !Number.isInteger(data.metaPatch.sendBackLimit) ||
              data.metaPatch.sendBackLimit < 1 ||
              data.metaPatch.sendBackLimit > 20
            ) {
              throw new PreviewError('invalid_request')
            }
            parsed.sendBackLimit = data.metaPatch.sendBackLimit
          }
          if (data.metaPatch.maxRounds !== undefined) {
            if (data.metaPatch.maxRounds === null) {
              parsed.maxRounds = null
            } else if (
              typeof data.metaPatch.maxRounds === 'number' &&
              Number.isInteger(data.metaPatch.maxRounds) &&
              data.metaPatch.maxRounds >= 1 &&
              data.metaPatch.maxRounds <= MAX_WORKFLOW_ROUNDS
            ) {
              parsed.maxRounds = data.metaPatch.maxRounds
            } else {
              throw new PreviewError('invalid_request')
            }
          }
          if (data.metaPatch.maxDurationMinutes !== undefined) {
            if (data.metaPatch.maxDurationMinutes === null) {
              parsed.maxDurationMinutes = null
            } else if (
              typeof data.metaPatch.maxDurationMinutes === 'number' &&
              Number.isInteger(data.metaPatch.maxDurationMinutes) &&
              data.metaPatch.maxDurationMinutes >= 1 &&
              data.metaPatch.maxDurationMinutes <= MAX_WORKFLOW_DURATION_MINUTES
            ) {
              parsed.maxDurationMinutes = data.metaPatch.maxDurationMinutes
            } else {
              throw new PreviewError('invalid_request')
            }
          }
          metaPatch = parsed
        }
        if (
          (op === 'addParallelSplit' ||
            op === 'moveStep' ||
            op === 'removeStep' ||
            op === 'patchStep' ||
            op === 'connectSteps') &&
          !stepId
        ) {
          throw new PreviewError('invalid_request')
        }
        if (op === 'moveStep' && direction === undefined) {
          throw new PreviewError('invalid_request')
        }
        if (op === 'patchStep' && !stepPatch) {
          throw new PreviewError('invalid_request')
        }
        if (op === 'patchMeta' && !metaPatch) {
          throw new PreviewError('invalid_request')
        }
        if (op === 'connectSteps' && !targetNodeId) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'editAst',
          text,
          op,
          ...(stepId !== undefined ? { stepId } : {}),
          ...(mode !== undefined ? { mode } : {}),
          ...(direction !== undefined ? { direction } : {}),
          ...(name !== undefined ? { name } : {}),
          ...(targetNodeId !== undefined ? { targetNodeId } : {}),
          ...(stepPatch !== undefined ? { stepPatch } : {}),
          ...(metaPatch !== undefined ? { metaPatch } : {}),
        }
      }
      case 'add': {
        assertAllowedKeys(data, ADD_KEYS)
        if (data.kind === 'url') {
          if (data.name !== undefined || data.text !== undefined) {
            throw new PreviewError('unexpected_field')
          }
          return { action: 'add', source: { kind: 'url', url: parseHttpUrl(data.url) } }
        }
        if (data.kind === 'file') {
          if (data.url !== undefined) throw new PreviewError('unexpected_field')
          const name = parseOptionalBoundedString(data.name, FILE_NAME_MAX, false)
          if (!name || !/\.ya?ml$/i.test(name)) throw new PreviewError('invalid_request')
          const text = parseYamlText(data.text)
          return { action: 'add', source: { kind: 'file', name, text } }
        }
        throw new PreviewError('invalid_request')
      }
      case 'save': {
        assertAllowedKeys(data, SAVE_KEYS)
        const workflowId =
          data.workflowId === undefined ? undefined : parseWorkflowId(data.workflowId)
        const text = parseYamlText(data.text)
        let approve: boolean | undefined
        if (data.approve !== undefined) {
          if (typeof data.approve !== 'boolean') throw new PreviewError('invalid_request')
          approve = data.approve
        }
        return { action: 'save', workflowId, text, ...(approve !== undefined ? { approve } : {}) }
      }
      case 'plan': {
        assertAllowedKeys(data, PLAN_KEYS)
        const planId = data.planId === undefined ? undefined : parsePlanId(data.planId)
        if (typeof data.prompt !== 'string') throw new PreviewError('missing_text')
        if (hasForbiddenMultiline(data.prompt)) throw new PreviewError('invalid_request')
        const prompt = data.prompt.trim()
        if (!prompt) throw new PreviewError('empty_text')
        if (prompt.length > TASK_TEXT_CHARS) throw new PreviewError('text_too_long')
        const currentYaml =
          data.currentYaml === undefined ? undefined : parseYamlText(data.currentYaml)
        let history: WorkflowPlanHistoryItem[] | undefined
        if (data.history !== undefined) {
          if (!Array.isArray(data.history) || data.history.length > MAX_PLAN_HISTORY) {
            throw new PreviewError('invalid_request')
          }
          history = data.history.map((item) => {
            if (!isRecord(item)) throw new PreviewError('invalid_request')
            assertAllowedKeys(item, new Set(['role', 'text']))
            if (item.role !== 'user' && item.role !== 'assistant') {
              throw new PreviewError('invalid_request')
            }
            if (
              typeof item.text !== 'string' ||
              hasForbiddenMultiline(item.text) ||
              item.text.length > TASK_NOTE_CHARS
            ) {
              throw new PreviewError('invalid_request')
            }
            return { role: item.role, text: item.text }
          })
        }
        let prefs: WorkflowPlanPrefs | undefined
        if (data.prefs !== undefined) {
          if (!isRecord(data.prefs)) throw new PreviewError('invalid_request')
          assertAllowedKeys(data.prefs, PLAN_PREFS_KEYS)
          if (data.prefs.addReview !== undefined && typeof data.prefs.addReview !== 'boolean') {
            throw new PreviewError('invalid_request')
          }
          if (
            data.prefs.allowParallel !== undefined &&
            typeof data.prefs.allowParallel !== 'boolean'
          ) {
            throw new PreviewError('invalid_request')
          }
          prefs = {
            ...(data.prefs.addReview !== undefined ? { addReview: data.prefs.addReview } : {}),
            ...(data.prefs.allowParallel !== undefined
              ? { allowParallel: data.prefs.allowParallel }
              : {}),
          }
        }
        const language =
          data.language === undefined
            ? undefined
            : (parseOptionalBoundedString(data.language, 32, false) ?? undefined)
        const projectPath =
          data.projectPath === undefined || data.projectPath === null
            ? undefined
            : this.context.project(data.projectPath)
        const agentId =
          data.agentId === undefined || data.agentId === null
            ? undefined
            : parseAgentIdField(data.agentId)
        return {
          action: 'plan',
          ...(planId !== undefined ? { planId } : {}),
          prompt,
          ...(currentYaml !== undefined ? { currentYaml } : {}),
          ...(history !== undefined ? { history } : {}),
          ...(prefs !== undefined ? { prefs } : {}),
          ...(language !== undefined ? { language } : {}),
          ...(projectPath !== undefined ? { projectPath } : {}),
          ...(agentId !== undefined ? { agentId } : {}),
        }
      }
      case 'cancelPlan': {
        assertAllowedKeys(data, CANCEL_PLAN_KEYS)
        return { action: 'cancelPlan', planId: parsePlanId(data.planId) }
      }
      case 'update': {
        assertAllowedKeys(data, UPDATE_KEYS)
        return { action: 'update', workflowId: parseWorkflowId(data.workflowId) }
      }
      case 'approve': {
        assertAllowedKeys(data, APPROVE_KEYS)
        if (data.confirmed !== undefined && data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'approve',
          workflowId: parseWorkflowId(data.workflowId),
          hash: parseWorkflowHash(data.hash),
        }
      }
      case 'keepMine': {
        assertAllowedKeys(data, KEEP_MINE_KEYS)
        return {
          action: 'keepMine',
          workflowId: parseWorkflowId(data.workflowId),
          hash: parseWorkflowHash(data.hash),
        }
      }
      case 'undoApprove': {
        assertAllowedKeys(data, UNDO_APPROVE_KEYS)
        return {
          action: 'undoApprove',
          workflowId: parseWorkflowId(data.workflowId),
          copyId: parseCopyId(data.copyId),
        }
      }
      case 'duplicate': {
        assertAllowedKeys(data, DUPLICATE_KEYS)
        let approve = true
        if (data.approve !== undefined) {
          if (typeof data.approve !== 'boolean') throw new PreviewError('invalid_request')
          approve = data.approve
        }
        return { action: 'duplicate', workflowId: parseWorkflowId(data.workflowId), approve }
      }
      case 'remove': {
        assertAllowedKeys(data, REMOVE_KEYS)
        if (data.confirmed !== undefined && data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'remove', workflowId: parseWorkflowId(data.workflowId) }
      }
      case 'setEnabled': {
        assertAllowedKeys(data, SET_ENABLED_KEYS)
        const workflowId = parseWorkflowId(data.workflowId)
        if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'setEnabled', workflowId, enabled: data.enabled }
      }
      case 'pin': {
        assertAllowedKeys(data, PIN_KEYS)
        const workflowId = parseWorkflowId(data.workflowId)
        const stepId = parseStepId(data.stepId)
        const pick = parsePinPick(data.pick)
        return { action: 'pin', workflowId, stepId, pick }
      }
      case 'checkRoles': {
        assertAllowedKeys(data, CHECK_ROLES_KEYS)
        const hasId = data.workflowId !== undefined
        const hasText = data.text !== undefined
        if (hasId === hasText) throw new PreviewError('invalid_request')
        const workflowId = hasId ? parseWorkflowId(data.workflowId) : undefined
        const text = hasText ? parseYamlText(data.text) : undefined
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
      case 'start': {
        assertAllowedKeys(data, START_KEYS)
        if (data.confirmed !== undefined && data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        const workflowId = parseWorkflowId(data.workflowId)
        if (typeof data.projectPath !== 'string' || data.projectPath.trim().length === 0) {
          throw new PreviewError('invalid_path')
        }
        const projectPath = this.context.project(data.projectPath)
        const agentId = parseAgentIdField(data.agentId)
        if (typeof data.text !== 'string') throw new PreviewError('missing_text')
        if (hasForbiddenMultiline(data.text)) throw new PreviewError('invalid_request')
        const text = data.text.trim()
        if (text.length === 0) throw new PreviewError('empty_text')
        if (text.length > TASK_TEXT_CHARS) throw new PreviewError('text_too_long')
        let title: string | undefined
        if (data.title !== undefined && data.title !== null) {
          if (typeof data.title !== 'string') throw new PreviewError('invalid_request')
          if (hasForbiddenControl(data.title)) throw new PreviewError('invalid_request')
          const trimmedTitle = data.title.trim()
          if (trimmedTitle.length > TASK_TITLE_CHARS) throw new PreviewError('text_too_long')
          if (trimmedTitle.length > 0) title = trimmedTitle
        }
        if (data.autoAgent !== undefined && typeof data.autoAgent !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.ignorePlanLimits !== undefined && typeof data.ignorePlanLimits !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.rolesChecked !== undefined && typeof data.rolesChecked !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const options = parseConfigOptions(data.options)
        const draftModel =
          data.draftModel === undefined || data.draftModel === null
            ? undefined
            : (parseOptionalBoundedString(data.draftModel, AUTO_MODEL_ID_CHARS, false) ?? undefined)
        const draftMode =
          data.draftMode === undefined || data.draftMode === null
            ? undefined
            : (parseOptionalBoundedString(data.draftMode, 64, false) ?? undefined)
        const permissionMode = parseWorkflowPermissionModeField(data.permissionMode)
        const stepModel = parseStepModelPolicy(data.stepModel)
        const maxRounds = parseOptionalCircuitCap(data.maxRounds, MAX_WORKFLOW_ROUNDS)
        const maxDurationMinutes = parseOptionalCircuitCap(
          data.maxDurationMinutes,
          MAX_WORKFLOW_DURATION_MINUTES,
        )
        const pins = parseStepPicksMap(data.pins)
        const stepOverrides = parseStepPicksMap(data.stepOverrides)
        const stepRoles = parseStepRolesMap(data.stepRoles)
        const worktree = parseWorktreeChoice(data.worktree)
        let from: { sessionId: string } | undefined
        if (data.from !== undefined) {
          if (!isRecord(data.from)) throw new PreviewError('invalid_request')
          assertAllowedKeys(data.from, new Set(['sessionId']))
          from = { sessionId: parseSessionIdField(data.from.sessionId) }
        }
        return {
          action: 'start',
          workflowId,
          projectPath,
          agentId,
          ...(data.autoAgent !== undefined ? { autoAgent: data.autoAgent } : {}),
          text,
          ...(title !== undefined ? { title } : {}),
          options,
          ...(draftModel !== undefined ? { draftModel } : {}),
          ...(draftMode !== undefined ? { draftMode } : {}),
          ...(permissionMode !== undefined ? { permissionMode } : {}),
          ...(stepModel !== undefined ? { stepModel } : {}),
          ...(data.ignorePlanLimits !== undefined
            ? { ignorePlanLimits: data.ignorePlanLimits }
            : {}),
          ...(maxRounds !== undefined ? { maxRounds } : {}),
          ...(maxDurationMinutes !== undefined ? { maxDurationMinutes } : {}),
          ...(pins !== undefined ? { pins } : {}),
          ...(stepOverrides !== undefined ? { stepOverrides } : {}),
          ...(stepRoles !== undefined ? { stepRoles } : {}),
          ...(data.rolesChecked !== undefined ? { rolesChecked: data.rolesChecked } : {}),
          ...(worktree !== undefined ? { worktree } : {}),
          ...(from !== undefined ? { from } : {}),
        }
      }
      case 'suggestions': {
        assertAllowedKeys(data, SUGGESTIONS_KEYS)
        return { action: 'suggestions', sessionId: parseSessionIdField(data.sessionId) }
      }
      case 'suggestionFile': {
        assertAllowedKeys(data, SUGGESTION_FILE_KEYS)
        return { action: 'suggestionFile', id: parseSuggestionId(data.id) }
      }
      case 'answerSuggestion': {
        assertAllowedKeys(data, ANSWER_SUGGESTION_KEYS)
        const id = parseSuggestionId(data.id)
        if (
          typeof data.answer !== 'string' ||
          !VALID_SUGGESTION_ANSWERS.has(data.answer as SuggestionAnswerKind)
        ) {
          throw new PreviewError('invalid_request')
        }
        const reason =
          data.reason === undefined
            ? undefined
            : (parseOptionalBoundedString(data.reason, REASON_MAX, false) ?? undefined)
        const agentId = data.agentId === undefined ? undefined : parseAgentIdField(data.agentId)
        const options = data.options === undefined ? undefined : parseConfigOptions(data.options)
        const permissionMode = parseWorkflowPermissionModeField(data.permissionMode)
        const stepModel = parseStepModelPolicy(data.stepModel)
        const maxRounds = parseOptionalCircuitCap(data.maxRounds, MAX_WORKFLOW_ROUNDS)
        const maxDurationMinutes = parseOptionalCircuitCap(
          data.maxDurationMinutes,
          MAX_WORKFLOW_DURATION_MINUTES,
        )
        const worktree = parseWorktreeChoice(data.worktree)
        const language =
          data.language === undefined
            ? undefined
            : (parseOptionalBoundedString(data.language, 32, false) ?? undefined)
        return {
          action: 'answerSuggestion',
          id,
          answer: data.answer as SuggestionAnswerKind,
          ...(reason !== undefined ? { reason } : {}),
          ...(agentId !== undefined ? { agentId } : {}),
          ...(options !== undefined ? { options } : {}),
          ...(permissionMode !== undefined ? { permissionMode } : {}),
          ...(stepModel !== undefined ? { stepModel } : {}),
          ...(maxRounds !== undefined ? { maxRounds } : {}),
          ...(maxDurationMinutes !== undefined ? { maxDurationMinutes } : {}),
          ...(worktree !== undefined ? { worktree } : {}),
          ...(language !== undefined ? { language } : {}),
        }
      }
      case 'communityWorkflow': {
        assertAllowedKeys(data, COMMUNITY_WORKFLOW_KEYS)
        const id = parseOptionalBoundedString(data.id, LISTING_ID_MAX, false)
        if (!id) throw new PreviewError('invalid_request')
        return { action: 'communityWorkflow', id }
      }
      case 'addCommunityWorkflow': {
        assertAllowedKeys(data, ADD_COMMUNITY_WORKFLOW_KEYS)
        const id = parseOptionalBoundedString(data.id, LISTING_ID_MAX, false)
        if (!id) throw new PreviewError('invalid_request')
        if (data.approve !== undefined && typeof data.approve !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        if (data.update !== undefined && typeof data.update !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        return {
          action: 'addCommunityWorkflow',
          id,
          approve: data.approve === true,
          update: data.update === true,
        }
      }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private async request<T>(fn: () => Promise<T>): Promise<T> {
    try {
      return await fn()
    } catch (error: unknown) {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    }
  }

  private async fetchAgents(): Promise<WireWorkflowAgent[]> {
    const raw = await this.request(() => this.context.port.request('agents.list', undefined))
    if (!Array.isArray(raw)) throw new PreviewError('request_failed')
    const agents: WireWorkflowAgent[] = []
    for (const item of raw) {
      const projected = projectAgent(item)
      if (projected) agents.push(projected)
    }
    return agents
  }

  private async fetchProjects(): Promise<WireWorkflowProject[]> {
    const raw = await this.request(() => this.context.port.request('projects.list', undefined))
    if (!Array.isArray(raw)) throw new PreviewError('request_failed')
    const projects: WireWorkflowProject[] = []
    for (const item of raw) {
      const projected = projectProject(item)
      if (projected) projects.push(projected)
    }
    return projects
  }

  private async fetchLibrarySnapshot(): Promise<WireWorkflowLibrarySnapshot> {
    // Keep first paint and library mutations decoupled from slow local CLI agent probing.
    const rawEntries = await this.request<WireWorkflowEntry[]>(() =>
      this.context.port.request('workflows.list', undefined),
    )
    if (!Array.isArray(rawEntries)) throw new PreviewError('request_failed')
    const workflows: WireWorkflowItem[] = []
    for (const raw of rawEntries) {
      const projected = projectWorkflowEntry(raw)
      if (!projected) throw new PreviewError('request_failed')
      workflows.push(projected)
    }
    this.knownWorkflows.clear()
    for (const item of workflows) this.trackWorkflow(item)
    return {
      workflows,
      defaultYaml: defaultWorkflowYaml(),
    }
  }

  private async fetchOptions(prepare?: AgentId[]): Promise<WireWorkflowOptions> {
    const [rawAgents, projects] = await Promise.all([
      this.request(() => this.context.port.request('agents.list', undefined)),
      this.fetchProjects(),
    ])
    if (!Array.isArray(rawAgents)) throw new PreviewError('request_failed')

    const projectedAgents: WireWorkflowAgent[] = []
    const runnableStatuses: (AgentStatus & { harnessId: ReturnType<typeof harnessOf> })[] = []
    for (const raw of rawAgents) {
      const projected = projectAgent(raw)
      if (!projected) continue
      projectedAgents.push(projected)
      const status = raw as AgentStatus
      runnableStatuses.push({ ...status, harnessId: harnessOf(status.id) })
    }

    const tryOptional = async <T>(fn: () => Promise<T>, fallback: T): Promise<T> => {
      try {
        return await fn()
      } catch {
        return fallback
      }
    }

    const fetchModelCatalog = async () => {
      const [rawOptions, rawProviders, rawConfigs] = await Promise.all([
        tryOptional(
          () => this.context.port.request('agents.options', undefined),
          [] as AgentOptions[],
        ),
        tryOptional(
          () => this.context.port.request('providers.list', undefined),
          [] as ModelProvider[],
        ),
        tryOptional(
          () => this.context.port.request('agentProviders.listAll', undefined),
          {} as Record<string, AgentProvidersConfig>,
        ),
      ])
      const byAgent = new Map(
        Array.isArray(rawOptions) ? rawOptions.map((entry) => [entry.agentId, entry]) : [],
      )
      const providers = Array.isArray(rawProviders) ? rawProviders : []
      const configs = isRecord(rawConfigs)
        ? (rawConfigs as Record<string, AgentProvidersConfig>)
        : {}
      return { byAgent, providers, configs }
    }

    const [wfSettings, initialCatalog] = await Promise.all([
      tryOptional(
        () => this.context.port.request('workflows.settings', undefined),
        null as WorkflowSettings | null,
      ),
      fetchModelCatalog(),
    ])

    let { byAgent, providers, configs } = initialCatalog
    const readFailed = new Set<AgentId>()
    if (prepare && prepare.length > 0) {
      const wanted = new Set<AgentId>(prepare)
      const targets = runnableStatuses.filter((status) => {
        if (!wanted.has(status.id)) return false
        const customAllowed =
          !supportsModelProviders(status.harnessId) || !configs[status.id]?.officialDisabled
        const cached = byAgent.get(status.id)
        return (
          customAllowed &&
          status.signIn !== 'required' &&
          !status.credentialExpired &&
          (!cached || cached.provisional === true)
        )
      })
      if (targets.length > 0) {
        await Promise.all(
          targets.map(async (status) => {
            try {
              await this.context.port.request('agents.readFirstOptions', { agentId: status.id })
            } catch {
              readFailed.add(status.id)
            }
          }),
        )
        const refreshed = await fetchModelCatalog()
        byAgent = refreshed.byAgent
        providers = refreshed.providers
        configs = refreshed.configs
      }
    }

    const resolvedAgents = workflowAgents({
      statuses: runnableStatuses,
      options: (id) => byAgent.get(id) ?? null,
      providers,
      agentProviders: (id) => configs[id],
      catalog: [],
      marketplace: { mcp: [], skills: [] },
    })
    const resolvedById = new Map(resolvedAgents.map((item) => [item.id, item]))
    const allowedMap = new Map(
      Array.isArray(wfSettings?.agents)
        ? wfSettings.agents.map((entry) => [
            entry.agentId,
            { allowed: entry.allowed === true, byDefault: entry.byDefault === true },
          ])
        : [],
    )
    const statusById = new Map(runnableStatuses.map((status) => [status.id, status]))

    const agents: WireWorkflowAgent[] = projectedAgents.map((agent) => {
      const aid = agent.id as AgentId
      const resolved = resolvedById.get(aid)
      const perm = allowedMap.get(aid)
      const status = statusById.get(aid)
      const cached = byAgent.get(aid)
      const customAllowed =
        !status || !supportsModelProviders(status.harnessId) || !configs[aid]?.officialDisabled
      const needsRead =
        customAllowed &&
        status?.signIn !== 'required' &&
        !status?.credentialExpired &&
        (!cached || cached.provisional === true)
      const agentEfforts = (resolved?.efforts ?? [])
        .map((e) => safeDisplay(e, EFFORT_MAX))
        .filter(Boolean)
      const models: WireWorkflowAgentModel[] = (resolved?.models ?? [])
        .map((m) => {
          const id = safeDisplay(m.value, AUTO_MODEL_ID_CHARS)
          if (!id) return null
          const name = safeDisplay(m.name, MAX_DISPLAY_CHARS) || id
          const rawEfforts =
            m.efforts ?? (m.value === resolved?.defaultModel ? resolved?.efforts : null)
          const efforts = (rawEfforts ?? []).map((e) => safeDisplay(e, EFFORT_MAX)).filter(Boolean)
          return { id, name, efforts }
        })
        .filter((m): m is WireWorkflowAgentModel => m !== null)
      return {
        ...agent,
        allowedForAuto: perm ? perm.allowed : agent.allowedForAuto,
        byDefaultForAuto: perm ? perm.byDefault : agent.byDefaultForAuto,
        models,
        efforts: agentEfforts,
        needsRead,
        ...(readFailed.has(aid) && needsRead ? { readFailed: true } : {}),
      }
    })

    const rawPool = wfSettings?.autoModelPool ?? null
    const autoModelPool =
      rawPool !== null && isAutoModelPool(rawPool) ? normalizeAutoModelPool(rawPool) : null

    return { agents, projects, autoModelPool }
  }

  private async refreshAfterMutation(): Promise<RefreshOutcome> {
    try {
      const snapshot = await this.fetchLibrarySnapshot()
      return { ...snapshot, refreshed: true }
    } catch (error: unknown) {
      return {
        refreshed: false,
        refreshError: mapHostError(error, 'request_failed'),
      }
    }
  }

  private projectAstView(view: WorkflowAstView | null): {
    astMeta: WireWorkflowAstMeta | null
    astSteps: WireWorkflowAstStep[]
  } {
    if (!view) return { astMeta: null, astSteps: [] }
    const astMeta: WireWorkflowAstMeta = {
      name: safeDisplay(view.name, MAX_DISPLAY_CHARS),
      shortName: safeDisplay(view.shortName, 40),
      description: view.description.slice(0, MAX_DESC_CHARS),
      when: view.when.slice(0, MAX_DESC_CHARS),
      sendBackLimit: view.sendBackLimit,
      maxRounds: view.maxRounds,
      maxDurationMinutes: view.maxDurationMinutes,
      localesCount: view.localesCount,
      hasComments: view.hasComments,
    }
    const astSteps: WireWorkflowAstStep[] = view.steps.slice(0, MAX_WORKFLOW_STEPS).map((s) => ({
      id: s.id,
      name: safeDisplay(s.name, MAX_DISPLAY_CHARS),
      mode: s.mode,
      output: s.output,
      prompt: s.prompt.slice(0, TASK_TEXT_CHARS),
      role: safeDisplay(s.role, MAX_DISPLAY_CHARS),
      host: safeDisplay(s.host, STEP_HOST_CHARS),
      project: safeDisplay(s.project, MAX_DESC_CHARS),
      hint: safeDisplay(s.hint, MAX_DISPLAY_CHARS),
      youReview: s.youReview,
      tools: {
        mcp: (s.tools.mcp ?? []).slice(0, 32),
        skills: (s.tools.skills ?? []).slice(0, 32),
      },
      outcomes: s.outcomes.slice(0, 16).map((o) => ({
        name: safeDisplay(o.name, 80),
        to: o.to.slice(0, MAX_WORKFLOW_STEPS),
        end: o.end,
        limit: o.limit,
      })),
    }))
    return { astMeta, astSteps }
  }

  private validateDraft(text: string) {
    const inspected = inspectWorkflowYaml(text)
    const syntaxError =
      inspected.syntaxError !== null
        ? safeDisplay(inspected.syntaxError, MAX_PROBLEM_MSG_CHARS) || 'Invalid YAML syntax'
        : null
    const problems = projectProblems(inspected.view?.problems ?? [])
    const valid = syntaxError === null && inspected.view !== null && problems.length === 0
    const steps = inspected.view?.workflow
      ? projectSteps(inspected.view.workflow as unknown as Record<string, unknown>, {})
      : []
    const format =
      typeof inspected.view?.format === 'number' && Number.isInteger(inspected.view.format)
        ? inspected.view.format
        : null
    const { astMeta, astSteps } = this.projectAstView(inspected.view)
    return {
      action: 'validate',
      valid,
      syntaxError,
      problems,
      name: inspected.view?.name ? safeDisplay(inspected.view.name, MAX_DISPLAY_CHARS) : null,
      format,
      stepCount: steps.length,
      steps,
      astMeta,
      astSteps,
    }
  }

  private editAstDraft(req: Extract<ParsedRequest, { action: 'editAst' }>) {
    const before = inspectWorkflowYaml(req.text)
    if (before.syntaxError !== null || !before.view) {
      return {
        ...this.validateDraft(req.text),
        action: 'editAst' as const,
        text: req.text,
        changed: false,
        selectedStepId: req.stepId ?? null,
      }
    }
    let nextText = req.text
    let selectedStepId: string | null = req.stepId ?? before.view.steps[0]?.id ?? null
    switch (req.op) {
      case 'addStep': {
        const mode: StepMode = req.mode ?? 'auto'
        const name =
          req.name ??
          (mode === 'input'
            ? 'Human Input'
            : mode === 'collab'
              ? 'Collaborate'
              : `Step ${before.view.steps.length + 1}`)
        const added = addWorkflowStep(req.text, {
          afterStepId: req.stepId ?? null,
          mode,
          name,
        })
        nextText = added.yaml
        if (added.stepId) selectedStepId = added.stepId
        break
      }
      case 'addParallelSplit': {
        const added = addParallelSplit(req.text, req.stepId!)
        nextText = added.yaml
        if (added.stepId) selectedStepId = added.stepId
        break
      }
      case 'moveStep': {
        nextText = moveWorkflowStep(req.text, req.stepId!, req.direction!)
        selectedStepId = req.stepId!
        break
      }
      case 'removeStep': {
        if (before.view.steps.length > 1) {
          nextText = removeWorkflowStep(req.text, req.stepId!)
          const after = inspectWorkflowYaml(nextText)
          selectedStepId = after.view?.steps[0]?.id ?? null
        }
        break
      }
      case 'upgradeToV2': {
        nextText = upgradeWorkflowYamlToV2(req.text)
        break
      }
      case 'patchStep': {
        nextText = patchWorkflowStep(req.text, req.stepId!, req.stepPatch!)
        selectedStepId = req.stepPatch?.id ?? req.stepId!
        break
      }
      case 'patchMeta': {
        nextText = patchWorkflowMeta(req.text, req.metaPatch!)
        break
      }
      case 'connectSteps': {
        nextText = connectWorkflowSteps(req.text, req.stepId!, req.targetNodeId!).yaml
        selectedStepId = req.stepId!
        break
      }
    }
    const validation = this.validateDraft(nextText)
    return {
      ...validation,
      action: 'editAst' as const,
      text: nextText,
      changed: nextText !== req.text,
      selectedStepId,
    }
  }

  private async addWorkflow(source: WorkflowAddSource) {
    const added = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('workflows.add', source),
    )
    const workflow = projectWorkflowEntry(added)
    if (!workflow) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'add',
      workflow,
      ...refresh,
    }
  }

  private async readCommunityWorkflow(listingId: string) {
    const raw = await this.request<CommunityWorkflow>(() =>
      this.context.port.request('market.communityWorkflow', { id: listingId }),
    )
    if (!isRecord(raw) || typeof raw.version !== 'string') {
      throw new PreviewError('request_failed')
    }
    const version = safeDisplay(raw.version, 64)
    const problem =
      typeof raw.problem === 'string'
        ? safeDisplay(raw.problem, MAX_PROBLEM_MSG_CHARS) || null
        : null
    let preview: WireCommunityWorkflowPreview | null = null
    if (isWorkflowObject(raw.workflow)) {
      const wf = raw.workflow
      const steps = projectSteps(wf as unknown as Record<string, unknown>, {})
      const summary = buildReviewSummary({ workflow: wf, approval: 'pending' }, null)
      preview = {
        name: safeDisplay(wf.name, MAX_DISPLAY_CHARS) || listingId,
        shortName: typeof wf.shortName === 'string' ? safeDisplay(wf.shortName, 40) || null : null,
        description: safeDisplay(wf.description, MAX_DESC_CHARS),
        when: typeof wf.when === 'string' ? safeDisplay(wf.when, MAX_DESC_CHARS) || null : null,
        format: typeof wf.format === 'number' && Number.isInteger(wf.format) ? wf.format : null,
        stepCount: steps.length,
        sendBackLimit: optPositiveInt(wf.sendBackLimit),
        maxRounds: optPositiveInt(wf.maxRounds),
        maxDurationMinutes: optPositiveInt(wf.maxDurationMinutes),
        steps,
        mcpTools: summary.mcpTools,
        skills: summary.skills,
        remoteHosts: summary.remoteHosts,
        agentStepCount: summary.agentStepCount,
        humanGateCount: summary.humanGateCount,
      }
    }

    if (this.knownWorkflows.size === 0) {
      await this.fetchLibrarySnapshot().catch(() => null)
    }

    let installedWorkflowId: string | null = null
    let installedVersion: string | null = null
    for (const item of this.knownWorkflows.values()) {
      if (item.communityListingId === listingId) {
        installedWorkflowId = item.id
        installedVersion = item.communityVersion
        break
      }
    }

    let takenDown = false
    let listedVersion: string | null = version || null
    try {
      const installed = await this.context.port.request('market.communityInstalled', {})
      const standing =
        isRecord(installed) && isRecord(installed.standings)
          ? installed.standings[listingId]
          : undefined
      if (standing && typeof standing === 'object') {
        if (standing.state === 'taken-down' || standing.state === 'gone') {
          takenDown = true
        } else if (
          (standing.state === 'listed' || standing.state === 'unlisted') &&
          typeof standing.current === 'string'
        ) {
          listedVersion = safeDisplay(standing.current, 64) || listedVersion
        }
      }
    } catch {
      // Standing enrichment is best-effort; never mask the communityWorkflow result.
    }

    return {
      action: 'communityWorkflow',
      id: listingId,
      version: listedVersion ?? version,
      problem,
      workflow: preview,
      installedWorkflowId,
      installedVersion,
      takenDown,
    }
  }

  private async addCommunityWorkflow(
    listingId: string,
    approveRequested: boolean,
    update: boolean,
  ) {
    // Matches upstream workflow-actions.ts: approve covers a first install only; updates wait
    // beside the approved version until the user compares and approves the new version.
    const approve = approveRequested && !update
    let entry = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('market.addCommunityWorkflow', {
        id: listingId,
        ...(approve ? { approve: true } : {}),
      }),
    )
    if (
      approve &&
      isRecord(entry) &&
      entry.approval === 'pending' &&
      entry.edited !== true &&
      !entry.pending &&
      Array.isArray(entry.problems) &&
      entry.problems.length === 0 &&
      typeof entry.hash === 'string' &&
      WORKFLOW_HASH_RE.test(entry.hash) &&
      typeof entry.id === 'string' &&
      WORKFLOW_ID_RE.test(entry.id)
    ) {
      try {
        entry = await this.context.port.request('workflows.approve', {
          workflowId: entry.id,
          hash: entry.hash,
        })
      } catch {
        // Fall back to standard approval card if file changed immediately.
      }
    }
    const workflow = projectWorkflowEntry(entry)
    if (!workflow) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'addCommunityWorkflow',
      id: listingId,
      update,
      workflow,
      ...refresh,
    }
  }

  private async readWorkflow(workflowId: string) {
    const res = await this.request(() =>
      this.context.port.request('workflows.read', { workflowId }),
    )
    if (!isRecord(res) || !isRecord(res.entry)) throw new PreviewError('request_failed')
    const rawEntry = res.entry as Partial<WireWorkflowEntry> & Record<string, unknown>
    const workflow = projectWorkflowEntry(rawEntry)
    if (!workflow || workflow.id !== workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)

    const evaluated = evaluateReviewRead(rawEntry, res.text, workflow)
    const pending = projectPendingRead(
      res.pending as PendingWorkflowRead | null | undefined,
      rawEntry,
    )

    const approved = isRecord(res.approved) ? (res.approved as Partial<ApprovedWorkflow>) : null
    const reviewSummary = buildReviewSummary(rawEntry, approved)
    const approvedText =
      approved &&
      typeof approved.text === 'string' &&
      !hasForbiddenMultiline(approved.text) &&
      Buffer.byteLength(approved.text, 'utf8') <= MAX_REVIEW_YAML_BYTES
        ? approved.text
        : null
    return {
      action: 'read',
      workflow,
      text: evaluated.text,
      approvedText,
      reviewHash: evaluated.reviewHash,
      reviewable: evaluated.reviewable,
      reviewBlockedReason: evaluated.reviewBlockedReason,
      pending,
      reviewSummary,
      approvedChanged: workflow.approval === 'changed' || approved !== null,
      approvedAt: workflow.approvedAt ?? optTimestamp(approved?.approvedAt),
      changedAt: workflow.changedAt ?? optTimestamp(approved?.changedAt),
    }
  }

  private async saveWorkflow(
    workflowId: string | undefined,
    text: string,
    approve: boolean | undefined,
  ) {
    if (workflowId !== undefined) {
      const known = this.knownWorkflows.get(workflowId)
      if (known?.readOnly) throw new PreviewError('operation_restricted')
    }
    // Validate YAML locally first so syntax or structural errors never overwrite a working file
    // and the UI retains the user's draft with exact problem locations.
    const check = this.validateDraft(text)
    if (!check.valid) {
      return {
        action: 'save',
        saved: false,
        workflow: null,
        text: null,
        syntaxError: check.syntaxError,
        problems: check.problems,
      }
    }
    const params: WorkflowSaveParams = {
      ...(workflowId !== undefined ? { workflowId } : {}),
      text,
      ...(approve !== undefined ? { approve } : {}),
    }
    const res = await this.request<WorkflowSaveResult>(() =>
      this.context.port.request('workflows.save', params),
    )
    if (!isRecord(res)) throw new PreviewError('request_failed')
    const workflow = projectWorkflowEntry(res.entry)
    if (!workflow || (workflowId !== undefined && workflow.id !== workflowId)) {
      throw new PreviewError('request_failed')
    }
    this.trackWorkflow(workflow)
    const savedText = typeof res.text === 'string' ? res.text : text
    const problems = projectProblems(res.problems)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'save',
      saved: true,
      workflow,
      text: savedText,
      syntaxError: null,
      problems,
      ...refresh,
    }
  }

  private async planWorkflow(req: Extract<ParsedRequest, { action: 'plan' }>) {
    if (req.agentId !== undefined) {
      const agents = await this.fetchAgents()
      const target = agents.find((a) => a.id === req.agentId)
      if (!target) throw new PreviewError('agent_unavailable')
      if (target.state === 'auth_required') throw new PreviewError('auth_required')
      if (target.state === 'missing' || target.state === 'unavailable') {
        throw new PreviewError('agent_unavailable')
      }
    }
    const params: WorkflowPlanParams = {
      ...(req.planId !== undefined ? { planId: req.planId } : {}),
      prompt: req.prompt,
      ...(req.currentYaml !== undefined ? { currentYaml: req.currentYaml } : {}),
      ...(req.history !== undefined ? { history: req.history } : {}),
      ...(req.prefs !== undefined ? { prefs: req.prefs } : {}),
      language: req.language ?? this.context.locale(),
      ...(req.projectPath !== undefined ? { projectPath: req.projectPath } : {}),
      ...(req.agentId !== undefined ? { agentId: req.agentId } : {}),
    }
    const res = await this.request<WorkflowPlanResult>(() =>
      this.context.port.request('workflows.plan', params),
    )
    if (!isRecord(res) || typeof res.yaml !== 'string') throw new PreviewError('request_failed')
    if (
      hasForbiddenMultiline(res.yaml) ||
      Buffer.byteLength(res.yaml, 'utf8') > WORKFLOW_FILE_BYTES
    ) {
      throw new PreviewError('request_failed')
    }
    const problems = projectProblems(res.problems)
    const rawWorkflow = isRecord(res.workflow) ? res.workflow : null
    const steps = projectSteps(rawWorkflow, {})
    const summary = safeDisplay(res.summary, MAX_DESC_CHARS)
    const name = rawWorkflow?.name ? safeDisplay(rawWorkflow.name, MAX_DISPLAY_CHARS) : null
    const valid = rawWorkflow !== null && problems.length === 0
    return {
      action: 'plan',
      planId: req.planId ?? null,
      yaml: res.yaml,
      summary,
      problems,
      valid,
      name,
      stepCount: steps.length,
      steps,
    }
  }

  private async cancelPlan(planId: string) {
    const res = await this.request(() =>
      this.context.port.request('workflows.cancelPlan', { planId }),
    )
    const cancelled = isRecord(res) && res.cancelled === true
    return { action: 'cancelPlan', planId, cancelled }
  }

  private async updateWorkflow(workflowId: string) {
    const res = await this.request(() =>
      this.context.port.request('workflows.update', { workflowId }),
    )
    if (!isRecord(res) || !isRecord(res.entry)) throw new PreviewError('request_failed')
    const workflow = projectWorkflowEntry(res.entry)
    if (!workflow || workflow.id !== workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'update',
      workflow,
      changed: res.changed === true,
      ...refresh,
    }
  }

  private async approveWorkflow(workflowId: string, hash: string) {
    // Matches upstream workflow-listing.tsx & workflow-actions.ts: pass the exact SHA-256 hash
    // directly to the host's `workflows.approve`, which authoritatively verifies hash equality
    // (returning `conflict` if the file or pending version changed since it was read) without
    // requiring a fragile client-side cache receipt or forcing re-review on unrelated changes.
    const approvedEntry = await this.request<ApprovedWorkflowEntry<WireWorkflowEntry>>(() =>
      this.context.port.request('workflows.approve', { workflowId, hash }),
    )
    const workflow = projectWorkflowEntry(approvedEntry)
    if (!workflow || workflow.id !== workflowId || workflow.approval !== 'approved') {
      throw new PreviewError('request_failed')
    }
    const rawReplacedCopy = isRecord(approvedEntry) ? approvedEntry.replacedCopy : undefined
    const replacedCopy =
      typeof rawReplacedCopy === 'string' &&
      rawReplacedCopy.trim().length > 0 &&
      rawReplacedCopy.length <= COPY_ID_MAX &&
      !hasForbiddenControl(rawReplacedCopy)
        ? rawReplacedCopy.trim()
        : null
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'approve',
      workflow,
      replacedCopy,
      ...refresh,
    }
  }

  private async keepMyWorkflow(workflowId: string, hash: string) {
    const updated = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('workflows.keepMine', { workflowId, hash }),
    )
    const workflow = projectWorkflowEntry(updated)
    if (!workflow || workflow.id !== workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'keepMine',
      workflow,
      ...refresh,
    }
  }

  private async undoApproveWorkflow(workflowId: string, copyId: string) {
    const updated = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('workflows.undoApprove', { workflowId, copyId }),
    )
    const workflow = projectWorkflowEntry(updated)
    if (!workflow || workflow.id !== workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'undoApprove',
      workflow,
      ...refresh,
    }
  }

  private async duplicateWorkflow(workflowId: string, approve: boolean) {
    const sourceRead = await this.request(() =>
      this.context.port.request('workflows.read', { workflowId }),
    )
    if (!isRecord(sourceRead) || !isRecord(sourceRead.entry)) {
      throw new PreviewError('request_failed')
    }
    const sourceWorkflow = projectWorkflowEntry(sourceRead.entry)
    if (!sourceWorkflow || sourceWorkflow.id !== workflowId) {
      throw new PreviewError('request_failed')
    }
    if (
      typeof sourceRead.text !== 'string' ||
      sourceRead.text.trim().length === 0 ||
      hasForbiddenMultiline(sourceRead.text) ||
      Buffer.byteLength(sourceRead.text, 'utf8') > WORKFLOW_FILE_BYTES
    ) {
      throw new PreviewError('invalid_request')
    }
    const copyName = buildCopyName(sourceWorkflow.name, this.context.locale().startsWith('zh'))
    const copiedText = patchWorkflowMeta(sourceRead.text, { name: copyName })
    const check = this.validateDraft(copiedText)
    if (!check.valid) throw new PreviewError('invalid_request')

    const res = await this.request<WorkflowSaveResult>(() =>
      this.context.port.request('workflows.save', { text: copiedText, approve }),
    )
    if (!isRecord(res)) throw new PreviewError('request_failed')
    const workflow = projectWorkflowEntry(res.entry)
    if (!workflow) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const savedText = typeof res.text === 'string' ? res.text : copiedText
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'duplicate',
      workflow,
      text: savedText,
      ...refresh,
    }
  }

  private async removeWorkflow(workflowId: string) {
    const known = this.knownWorkflows.get(workflowId)
    if (known && !known.removable) throw new PreviewError('operation_restricted')

    await this.request<void>(() => this.context.port.request('workflows.remove', { workflowId }))
    this.knownWorkflows.delete(workflowId)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'remove',
      workflowId,
      ...refresh,
    }
  }

  private async setWorkflowEnabled(workflowId: string, enabled: boolean) {
    const updated = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('workflows.setEnabled', { workflowId, enabled }),
    )
    const workflow = projectWorkflowEntry(updated)
    if (!workflow || workflow.id !== workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'setEnabled',
      workflow,
      ...refresh,
    }
  }

  private async pinWorkflowStep(workflowId: string, stepId: string, pick: StepPick | null) {
    const known = this.knownWorkflows.get(workflowId)
    if (known && !known.agentStepIds.has(stepId)) throw new PreviewError('invalid_request')
    if (pick !== null) {
      const agents = await this.fetchAgents()
      const target = agents.find((a) => a.id === pick.agentId)
      if (!target) throw new PreviewError('agent_unavailable')
      if (target.state === 'auth_required') throw new PreviewError('auth_required')
      if (target.state === 'missing' || target.state === 'unavailable') {
        throw new PreviewError('agent_unavailable')
      }
    }
    const updated = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('workflows.pin', { workflowId, stepId, pick }),
    )
    const workflow = projectWorkflowEntry(updated)
    if (!workflow || workflow.id !== workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'pin',
      workflow,
      stepId,
      ...refresh,
    }
  }

  private async checkRoles(req: Extract<ParsedRequest, { action: 'checkRoles' }>) {
    const base = req.workflowId !== undefined ? { workflowId: req.workflowId } : { text: req.text! }
    const raw = await this.request<RoleCheck>(() =>
      this.context.port.request('tasks.checkRoles', {
        ...base,
        ...(req.pins !== undefined ? { pins: req.pins } : {}),
        ...(req.stepOverrides !== undefined ? { stepOverrides: req.stepOverrides } : {}),
        ...(req.stepRoles !== undefined ? { stepRoles: req.stepRoles } : {}),
      }),
    )
    const checked = projectRoleCheck(raw)
    return {
      action: 'checkRoles',
      ...checked,
    }
  }

  private async startTask(id: number, req: Extract<ParsedRequest, { action: 'start' }>) {
    // Authoritatively re-read the workflow and verify project + agent availability before start.
    const [rawRead, agents, projects, rawAgentOptions] = await Promise.all([
      this.request(() =>
        this.context.port.request('workflows.read', { workflowId: req.workflowId }),
      ),
      this.fetchAgents(),
      this.fetchProjects(),
      req.draftModel !== undefined
        ? this.context.port.request('agents.options', undefined).catch(() => [] as AgentOptions[])
        : Promise.resolve([] as AgentOptions[]),
    ])
    if (!isRecord(rawRead)) throw new PreviewError('request_failed')
    const workflow = projectWorkflowEntry(rawRead.entry)
    if (!workflow || workflow.id !== req.workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    if (!workflow.usable) {
      throw new PreviewError('operation_restricted')
    }
    const project = projects.find((p) => p.path === req.projectPath)
    if (!project || project.missing) {
      throw new PreviewError('project_unavailable')
    }
    const agent = agents.find((a) => a.id === req.agentId)
    if (!agent) throw new PreviewError('agent_unavailable')
    if (agent.state === 'auth_required') throw new PreviewError('auth_required')
    if (agent.state === 'missing' || agent.state === 'unavailable') {
      throw new PreviewError('agent_unavailable')
    }

    const resolvedOptions: Record<string, string | boolean> = {}
    if (req.draftModel !== undefined) {
      const cached = Array.isArray(rawAgentOptions)
        ? (rawAgentOptions.find((entry) => entry.agentId === req.agentId) ?? null)
        : null
      Object.assign(
        resolvedOptions,
        optionsOfPick(cached, { agentId: req.agentId, model: req.draftModel, effort: null }),
      )
    }
    if (this.context.draftOptions) {
      try {
        const draft = this.context.draftOptions(id)
        if (draft) {
          const settings = draft.draftSettings(req.draftModel)
          if (settings.agentId === req.agentId) {
            for (const { kind, option, picked } of settings.controls) {
              if (kind !== 'collaboration' && picked !== undefined)
                resolvedOptions[option.id] = picked
            }
          }
        }
      } catch {
        // Ignore stale draft option handles; explicit options and draftModel remain intact.
      }
    }
    if (
      req.draftMode !== undefined &&
      req.permissionMode === undefined &&
      req.draftMode !== 'plan'
    ) {
      const modeKey = modeOptionIdFor(req.agentId) ?? 'mode'
      resolvedOptions[modeKey] = req.draftMode
    }
    Object.assign(resolvedOptions, req.options)

    const startParams: TaskStart & { from?: { sessionId: string } } = {
      projectPath: project.path,
      workflowId: req.workflowId,
      text: req.text,
      ...(req.title !== undefined ? { title: req.title } : {}),
      agentId: req.agentId,
      ...(req.autoAgent !== undefined ? { autoAgent: req.autoAgent } : {}),
      options: resolvedOptions,
      ...(req.permissionMode !== undefined ? { permissionMode: req.permissionMode } : {}),
      ...(req.stepModel !== undefined ? { stepModel: req.stepModel } : {}),
      ...(req.ignorePlanLimits !== undefined ? { ignorePlanLimits: req.ignorePlanLimits } : {}),
      ...(req.maxRounds !== undefined ? { maxRounds: req.maxRounds } : {}),
      ...(req.maxDurationMinutes !== undefined
        ? { maxDurationMinutes: req.maxDurationMinutes }
        : {}),
      ...(req.pins !== undefined ? { pins: req.pins } : {}),
      ...(req.stepOverrides !== undefined ? { stepOverrides: req.stepOverrides } : {}),
      ...(req.stepRoles !== undefined ? { stepRoles: req.stepRoles } : {}),
      ...(req.rolesChecked !== undefined ? { rolesChecked: req.rolesChecked } : {}),
      ...(req.worktree !== undefined ? { worktree: req.worktree } : {}),
      ...(req.from !== undefined ? { from: req.from } : {}),
      language: this.context.locale(),
    }
    const view = await this.request<TaskView>(() =>
      this.context.port.request('tasks.start', startParams),
    )
    if (
      !isRecord(view) ||
      typeof view.id !== 'string' ||
      !TASK_ID_RE.test(view.id) ||
      view.workflowId !== req.workflowId
    ) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'start',
      taskId: view.id,
      workflowId: workflow.id,
      title: safeDisplay(view.title, MAX_DISPLAY_CHARS) || workflow.name,
      status: typeof view.status === 'string' ? safeDisplay(view.status, 32) : 'running',
    }
  }

  private async listSuggestions(sessionId: string) {
    const raw = await this.request(() =>
      this.context.port.request('workflows.suggestions', { sessionId }),
    )
    if (!Array.isArray(raw)) throw new PreviewError('request_failed')
    const suggestions: WireWorkflowSuggestion[] = []
    for (const item of raw) {
      const projected = projectSuggestion(item)
      if (projected) suggestions.push(projected)
    }
    return {
      action: 'suggestions',
      sessionId,
      suggestions,
    }
  }

  private async readSuggestionFile(id: string) {
    const raw = await this.request(() =>
      this.context.port.request('workflows.suggestionFile', { id }),
    )
    if (
      !isRecord(raw) ||
      typeof raw.text !== 'string' ||
      hasForbiddenMultiline(raw.text) ||
      Buffer.byteLength(raw.text, 'utf8') > WORKFLOW_FILE_BYTES
    ) {
      throw new PreviewError('request_failed')
    }
    return {
      action: 'suggestionFile',
      id,
      text: raw.text,
    }
  }

  private async answerSuggestion(req: Extract<ParsedRequest, { action: 'answerSuggestion' }>) {
    const raw = await this.request<WorkflowSuggestion>(() =>
      this.context.port.request('workflows.answerSuggestion', {
        id: req.id,
        answer: req.answer,
        ...(req.reason !== undefined ? { reason: req.reason } : {}),
        ...(req.agentId !== undefined ? { agentId: req.agentId } : {}),
        ...(req.options !== undefined ? { options: req.options } : {}),
        ...(req.permissionMode !== undefined ? { permissionMode: req.permissionMode } : {}),
        ...(req.stepModel !== undefined ? { stepModel: req.stepModel } : {}),
        ...(req.maxRounds !== undefined ? { maxRounds: req.maxRounds } : {}),
        ...(req.maxDurationMinutes !== undefined
          ? { maxDurationMinutes: req.maxDurationMinutes }
          : {}),
        ...(req.worktree !== undefined ? { worktree: req.worktree } : {}),
        ...(req.language !== undefined ? { language: req.language } : {}),
      }),
    )
    const suggestion = projectSuggestion(raw)
    if (!suggestion) throw new PreviewError('request_failed')
    return {
      action: 'answerSuggestion',
      suggestion,
    }
  }
}
