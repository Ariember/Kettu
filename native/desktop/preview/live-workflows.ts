// Live workflows service for GPUI --live mode. Translates strictly validated UI actions into
// real host `workflows.list/read/save/approve/remove/pin/setEnabled` and `tasks.start` calls,
// preserves host approval/permission/limit boundaries (never auto-approving on save, binding
// explicit approval strictly to the full YAML and SHA-256 hash shown to the user, never skipping
// plan limits, and never starting unapproved/disabled/invalid workflows), validates ownership on
// targeted actions, and projects credential-free payloads without masking failures.
import { createHash } from 'node:crypto'
import path from 'node:path'
import type { AgentStatus, HostEvent, Project } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { PortRequestError } from '@shared/port-rpc'
import type { AgentId } from '@shared/thread'
import {
  AUTO_MODEL_ID_CHARS,
  canRunWorkflowSteps,
  isLocalHostAlias,
  LEGACY_OFFICIAL,
  MAX_WORKFLOW_STEPS,
  STEP_MODES,
  TASK_TEXT_CHARS,
  TASK_TITLE_CHARS,
  usableWorkflow,
  WORKFLOW_FILE_BYTES,
  WORKFLOW_ID_CHARS,
  WORKFLOW_NAME_CHARS,
  WORKFLOW_SOURCES,
  type ApprovedWorkflow,
  type StepMode,
  type StepPick,
  type TaskStart,
  type TaskView,
  type WireWorkflowEntry,
  type Workflow,
  type WorkflowProblem,
  type WorkflowSaveResult,
} from '@shared/workflow'
import { defaultWorkflowYaml, inspectWorkflowYaml, patchWorkflowMeta } from '@shared/workflow-ast'
import { diffWorkflows } from '@shared/workflow-diff'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const WORKFLOW_ID_RE = /^[a-z0-9][a-z0-9-]{0,63}$/
const WORKFLOW_HASH_RE = /^[0-9a-f]{64}$/
const TASK_ID_RE = /^t-[a-z0-9][a-z0-9-]{1,30}$/
const STEP_ID_MAX = 64
const EFFORT_MAX = 64
const MAX_DISPLAY_CHARS = 160
const MAX_DESC_CHARS = 480
const MAX_PROBLEM_AT_CHARS = 120
const MAX_PROBLEM_MSG_CHARS = 320
const MAX_PROBLEMS = 40
// Upper bound for full un-truncated YAML display during approval review. Files larger than this
// cannot be guaranteed to render in full without truncation and are refused for approval.
export const MAX_REVIEW_YAML_BYTES = 64 * 1024

const LIST_KEYS = new Set(['action'])
const OPTIONS_KEYS = new Set(['action'])
const READ_KEYS = new Set(['action', 'workflowId'])
const VALIDATE_KEYS = new Set(['action', 'text'])
// Deliberately omit `approve`: saving from the desktop editor never self-approves a workflow.
const SAVE_KEYS = new Set(['action', 'workflowId', 'text'])
const APPROVE_KEYS = new Set(['action', 'workflowId', 'hash', 'confirmed'])
const DUPLICATE_KEYS = new Set(['action', 'workflowId'])
const REMOVE_KEYS = new Set(['action', 'workflowId', 'confirmed'])
const SET_ENABLED_KEYS = new Set(['action', 'workflowId', 'enabled'])
const PIN_KEYS = new Set(['action', 'workflowId', 'stepId', 'pick'])
// Deliberately omit `permissionMode`, `host`, `project` from step pin edits to avoid escalation.
const PIN_PICK_KEYS = new Set(['agentId', 'model', 'effort'])
// Deliberately omit `ignorePlanLimits`, `permissionMode`, `options`, `worktree`: respect host
// permission policies and plan limits at all times.
const START_KEYS = new Set([
  'action',
  'workflowId',
  'projectPath',
  'agentId',
  'text',
  'title',
  'confirmed',
])

const VALID_SOURCES: ReadonlySet<string> = new Set<string>([...WORKFLOW_SOURCES, LEGACY_OFFICIAL])
const VALID_APPROVALS: ReadonlySet<string> = new Set<string>([
  'approved',
  'pending',
  'changed',
  LEGACY_OFFICIAL,
])
const VALID_STEP_MODES: ReadonlySet<string> = new Set<string>(STEP_MODES)

export type WireAgentAvailability =
  'available' | 'unchecked' | 'missing' | 'auth_required' | 'unavailable'

export type ReviewBlockedReason = 'truncated' | 'unreadable' | 'hash_mismatch' | 'invalid'

export interface WireWorkflowAgent {
  id: string
  name: string
  harnessId: string
  state: WireAgentAvailability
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
  hint: string | null
  outcomes: WireWorkflowOutcome[]
  pin: WireStepPin | null
}

export interface WireWorkflowItem {
  id: string
  name: string
  shortName: string | null
  description: string
  when: string | null
  format: number | null
  source: string
  readOnly: boolean
  removable: boolean
  pluginName: string | null
  approval: 'approved' | 'pending' | 'changed' | 'official'
  enabled: boolean
  usable: boolean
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
}

export interface WireWorkflowLibrarySnapshot {
  workflows: WireWorkflowItem[]
  defaultYaml: string
}

export interface WireWorkflowOptions {
  agents: WireWorkflowAgent[]
  projects: WireWorkflowProject[]
}

type RefreshOutcome =
  | (WireWorkflowLibrarySnapshot & { refreshed: true })
  | { refreshed: false; refreshError: SafeErrorCode }

interface TrackedWorkflow {
  id: string
  readOnly: boolean
  removable: boolean
  usable: boolean
  agentStepIds: Set<string>
}

interface ReviewedSnapshot {
  hash: string
  shownAt: number
}

type ParsedRequest =
  | { action: 'list' }
  | { action: 'options' }
  | { action: 'read'; workflowId: string }
  | { action: 'validate'; text: string }
  | { action: 'save'; workflowId?: string; text: string }
  | { action: 'approve'; workflowId: string; hash: string }
  | { action: 'duplicate'; workflowId: string }
  | { action: 'remove'; workflowId: string }
  | { action: 'setEnabled'; workflowId: string; enabled: boolean }
  | {
      action: 'pin'
      workflowId: string
      stepId: string
      pick: { agentId: AgentId; model: string | null; effort: string | null } | null
    }
  | {
      action: 'start'
      workflowId: string
      projectPath: string
      agentId: AgentId
      text: string
      title?: string
    }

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

function parseYamlText(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('missing_text')
  if (value.trim().length === 0) throw new PreviewError('empty_text')
  if (hasForbiddenMultiline(value)) throw new PreviewError('invalid_request')
  if (Buffer.byteLength(value, 'utf8') > WORKFLOW_FILE_BYTES) {
    throw new PreviewError('text_too_long')
  }
  return value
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

function parsePinPick(
  value: unknown,
): { agentId: AgentId; model: string | null; effort: string | null } | null {
  if (value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  assertAllowedKeys(value, PIN_PICK_KEYS)
  const agentId = parseAgentIdField(value.agentId)
  const model = parseOptionalBoundedString(value.model, AUTO_MODEL_ID_CHARS, true)
  const effort = parseOptionalBoundedString(value.effort, EFFORT_MAX, true)
  return { agentId, model, effort }
}

function projectAgentAvailability(state: unknown): WireAgentAvailability {
  switch (state) {
    case 'ready':
      return 'available'
    case 'unchecked':
      return 'unchecked'
    case 'missing':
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
  return {
    id: agent.id,
    name,
    harnessId,
    state: projectAgentAvailability(agent.state),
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
  return {
    agentId: raw.agentId,
    model: model.length > 0 ? model : null,
    effort: effort.length > 0 ? effort : null,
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

function isUserRemovable(entry: Partial<WireWorkflowEntry>): boolean {
  const origin = entry.origin && isRecord(entry.origin) ? entry.origin : null
  return entry.source === 'user' && origin === null
}

function projectWorkflowEntry(raw: unknown): WireWorkflowItem | null {
  if (!isRecord(raw)) return null
  const entry = raw as Partial<WireWorkflowEntry>
  if (typeof entry.id !== 'string' || !WORKFLOW_ID_RE.test(entry.id)) return null
  if (typeof entry.source !== 'string' || !VALID_SOURCES.has(entry.source)) return null
  if (typeof entry.approval !== 'string' || !VALID_APPROVALS.has(entry.approval)) return null

  const rawProblems = Array.isArray(entry.problems) ? entry.problems : []
  const problems = projectProblems(rawProblems)
  const rawWorkflow = isRecord(entry.workflow) ? entry.workflow : null
  const rawPins = isRecord(entry.pins) ? entry.pins : {}

  const steps: WireWorkflowStep[] = []
  if (rawWorkflow && Array.isArray(rawWorkflow.steps)) {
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
        hint,
        outcomes,
        pin,
      })
    }
  }

  const origin = entry.origin && isRecord(entry.origin) ? entry.origin : null
  const isPlugin = entry.source === 'plugin' || origin?.kind === 'plugin'
  const readOnly = isPlugin || entry.source === LEGACY_OFFICIAL
  const removable = !readOnly && isUserRemovable(entry)
  const pluginName =
    origin?.kind === 'plugin' && typeof origin.plugin === 'string'
      ? safeDisplay(origin.plugin, 80) || null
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

  return {
    id: entry.id,
    name,
    shortName,
    description,
    when,
    format,
    source: entry.source,
    readOnly,
    removable,
    pluginName,
    approval,
    enabled,
    usable,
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

function buildCopyName(baseName: string, isZh: boolean): string {
  const suffix = isZh ? '（副本）' : ' (Copy)'
  const clean = safeDisplay(baseName, WORKFLOW_NAME_CHARS) || (isZh ? '工作流' : 'Workflow')
  const maxBase = Math.max(1, WORKFLOW_NAME_CHARS - suffix.length)
  return `${clean.slice(0, maxBase).trim()}${suffix}`
}

export class WorkflowsService {
  private closed = false
  private knownWorkflows = new Map<string, TrackedWorkflow>()
  /** Exact workflowId -> hash receipts verified from a full, untruncated read shown to the user. */
  private reviewedSnapshots = new Map<string, ReviewedSnapshot>()

  constructor(private readonly context: ServiceContext) {}

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)
    switch (req.action) {
      case 'list':
        return { action: 'list', ...(await this.fetchLibrarySnapshot()) }
      case 'options':
        return { action: 'options', ...(await this.fetchOptions()) }
      case 'read':
        return this.readWorkflow(req.workflowId)
      case 'validate':
        return this.validateDraft(req.text)
      case 'save':
        return this.saveWorkflow(req.workflowId, req.text)
      case 'approve':
        return this.approveWorkflow(req.workflowId, req.hash)
      case 'duplicate':
        return this.duplicateWorkflow(req.workflowId)
      case 'remove':
        return this.removeWorkflow(req.workflowId)
      case 'setEnabled':
        return this.setWorkflowEnabled(req.workflowId, req.enabled)
      case 'pin':
        return this.pinWorkflowStep(req.workflowId, req.stepId, req.pick)
      case 'start':
        return this.startTask(req)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (event.type === 'workflows.changed') {
      // Any library change invalidates previously shown approval snapshots until re-read.
      this.reviewedSnapshots.clear()
      this.context.emit(0, { event: 'changed' })
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.knownWorkflows.clear()
    this.reviewedSnapshots.clear()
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
      agentStepIds,
    })
  }

  private requireListedWorkflow(workflowId: string): TrackedWorkflow {
    const known = this.knownWorkflows.get(workflowId)
    if (!known) throw new PreviewError('not_found')
    return known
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
        return { action: 'options' }
      }
      case 'read': {
        assertAllowedKeys(data, READ_KEYS)
        return { action: 'read', workflowId: parseWorkflowId(data.workflowId) }
      }
      case 'validate': {
        assertAllowedKeys(data, VALIDATE_KEYS)
        return { action: 'validate', text: parseYamlText(data.text) }
      }
      case 'save': {
        assertAllowedKeys(data, SAVE_KEYS)
        const workflowId =
          data.workflowId === undefined ? undefined : parseWorkflowId(data.workflowId)
        const text = parseYamlText(data.text)
        return { action: 'save', workflowId, text }
      }
      case 'approve': {
        assertAllowedKeys(data, APPROVE_KEYS)
        if (data.confirmed !== true) throw new PreviewError('invalid_request')
        return {
          action: 'approve',
          workflowId: parseWorkflowId(data.workflowId),
          hash: parseWorkflowHash(data.hash),
        }
      }
      case 'duplicate': {
        assertAllowedKeys(data, DUPLICATE_KEYS)
        return { action: 'duplicate', workflowId: parseWorkflowId(data.workflowId) }
      }
      case 'remove': {
        assertAllowedKeys(data, REMOVE_KEYS)
        if (data.confirmed !== true) throw new PreviewError('invalid_request')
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
      case 'start': {
        assertAllowedKeys(data, START_KEYS)
        // Explicit user confirmation is mandatory before starting any workflow task.
        if (data.confirmed !== true) throw new PreviewError('invalid_request')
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
        return { action: 'start', workflowId, projectPath, agentId, text, title }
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

  private async fetchOptions(): Promise<WireWorkflowOptions> {
    const [agents, projects] = await Promise.all([this.fetchAgents(), this.fetchProjects()])
    return { agents, projects }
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

  private validateDraft(text: string) {
    const inspected = inspectWorkflowYaml(text)
    const syntaxError =
      inspected.syntaxError !== null
        ? safeDisplay(inspected.syntaxError, MAX_PROBLEM_MSG_CHARS) || 'Invalid YAML syntax'
        : null
    const problems = projectProblems(inspected.view?.problems ?? [])
    const valid = syntaxError === null && inspected.view !== null && problems.length === 0
    return {
      action: 'validate',
      valid,
      syntaxError,
      problems,
      name: inspected.view?.name ? safeDisplay(inspected.view.name, MAX_DISPLAY_CHARS) : null,
      stepCount: inspected.view?.steps.length ?? 0,
    }
  }

  private async readWorkflow(workflowId: string) {
    this.requireListedWorkflow(workflowId)
    const res = await this.request(() =>
      this.context.port.request('workflows.read', { workflowId }),
    )
    if (!isRecord(res) || !isRecord(res.entry)) throw new PreviewError('request_failed')
    const rawEntry = res.entry as Partial<WireWorkflowEntry>
    const workflow = projectWorkflowEntry(rawEntry)
    if (!workflow || workflow.id !== workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)

    const evaluated = evaluateReviewRead(rawEntry, res.text, workflow)
    if (evaluated.reviewable && evaluated.reviewHash) {
      this.reviewedSnapshots.set(workflowId, {
        hash: evaluated.reviewHash,
        shownAt: Date.now(),
      })
    } else {
      this.reviewedSnapshots.delete(workflowId)
    }

    const approved = isRecord(res.approved) ? (res.approved as Partial<ApprovedWorkflow>) : null
    const reviewSummary = buildReviewSummary(rawEntry, approved)
    return {
      action: 'read',
      workflow,
      text: evaluated.text,
      reviewHash: evaluated.reviewHash,
      reviewable: evaluated.reviewable,
      reviewBlockedReason: evaluated.reviewBlockedReason,
      reviewSummary,
      approvedChanged: workflow.approval === 'changed' || approved !== null,
      approvedAt: workflow.approvedAt ?? optTimestamp(approved?.approvedAt),
      changedAt: workflow.changedAt ?? optTimestamp(approved?.changedAt),
    }
  }

  private async saveWorkflow(workflowId: string | undefined, text: string) {
    if (workflowId !== undefined) {
      const known = this.requireListedWorkflow(workflowId)
      if (known.readOnly) throw new PreviewError('operation_restricted')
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
    // Never pass `approve: true`: host approval remains an explicit user boundary.
    const params = workflowId !== undefined ? { workflowId, text } : { text }
    const res = await this.request<WorkflowSaveResult>(() =>
      this.context.port.request('workflows.save', params),
    )
    if (!isRecord(res)) throw new PreviewError('request_failed')
    const workflow = projectWorkflowEntry(res.entry)
    if (!workflow || (workflowId !== undefined && workflow.id !== workflowId)) {
      throw new PreviewError('request_failed')
    }
    this.reviewedSnapshots.delete(workflow.id)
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

  private async approveWorkflow(workflowId: string, hash: string) {
    this.requireListedWorkflow(workflowId)
    // Strictly bind approval to a full, un-truncated read that was actually shown to the user.
    const shown = this.reviewedSnapshots.get(workflowId)
    if (!shown || shown.hash !== hash) {
      throw new PreviewError('conflict')
    }

    // Re-read from host right before approving to reject stale, truncated, unreadable, or mutated
    // files without relying on cached state.
    const latest = await this.request(() =>
      this.context.port.request('workflows.read', { workflowId }),
    )
    if (!isRecord(latest) || !isRecord(latest.entry)) {
      this.reviewedSnapshots.delete(workflowId)
      throw new PreviewError('request_failed')
    }
    const rawEntry = latest.entry as Partial<WireWorkflowEntry>
    const latestWorkflow = projectWorkflowEntry(rawEntry)
    if (!latestWorkflow || latestWorkflow.id !== workflowId) {
      this.reviewedSnapshots.delete(workflowId)
      throw new PreviewError('request_failed')
    }
    const evaluated = evaluateReviewRead(rawEntry, latest.text, latestWorkflow)
    if (!evaluated.reviewable || evaluated.reviewHash !== hash) {
      this.reviewedSnapshots.delete(workflowId)
      if (evaluated.reviewBlockedReason === 'invalid') {
        throw new PreviewError('invalid_request')
      }
      throw new PreviewError('conflict')
    }

    const approvedEntry = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('workflows.approve', { workflowId, hash }),
    )
    const workflow = projectWorkflowEntry(approvedEntry)
    if (!workflow || workflow.id !== workflowId || workflow.approval !== 'approved') {
      throw new PreviewError('request_failed')
    }
    this.reviewedSnapshots.delete(workflowId)
    this.trackWorkflow(workflow)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'approve',
      workflow,
      ...refresh,
    }
  }

  private async duplicateWorkflow(workflowId: string) {
    this.requireListedWorkflow(workflowId)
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

    // Never pass `approve: true`: duplicated workflows always start unapproved.
    const res = await this.request<WorkflowSaveResult>(() =>
      this.context.port.request('workflows.save', { text: copiedText }),
    )
    if (!isRecord(res)) throw new PreviewError('request_failed')
    const workflow = projectWorkflowEntry(res.entry)
    if (!workflow) throw new PreviewError('request_failed')
    this.reviewedSnapshots.delete(workflow.id)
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
    const known = this.requireListedWorkflow(workflowId)
    if (!known.removable) throw new PreviewError('operation_restricted')
    // Authoritatively re-verify ownership on host: only user-authored workflows may be removed.
    const latest = await this.request(() =>
      this.context.port.request('workflows.read', { workflowId }),
    )
    if (!isRecord(latest) || !isRecord(latest.entry)) throw new PreviewError('request_failed')
    const latestWorkflow = projectWorkflowEntry(latest.entry)
    if (!latestWorkflow || latestWorkflow.id !== workflowId) {
      throw new PreviewError('request_failed')
    }
    if (!latestWorkflow.removable) throw new PreviewError('operation_restricted')

    await this.request<void>(() => this.context.port.request('workflows.remove', { workflowId }))
    this.knownWorkflows.delete(workflowId)
    this.reviewedSnapshots.delete(workflowId)
    const refresh = await this.refreshAfterMutation()
    return {
      action: 'remove',
      workflowId,
      ...refresh,
    }
  }

  private async setWorkflowEnabled(workflowId: string, enabled: boolean) {
    this.requireListedWorkflow(workflowId)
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

  private async pinWorkflowStep(
    workflowId: string,
    stepId: string,
    pick: { agentId: AgentId; model: string | null; effort: string | null } | null,
  ) {
    const known = this.requireListedWorkflow(workflowId)
    if (!known.agentStepIds.has(stepId)) throw new PreviewError('invalid_request')
    let hostPick: StepPick | null = null
    if (pick !== null) {
      const agents = await this.fetchAgents()
      const target = agents.find((a) => a.id === pick.agentId)
      if (!target) throw new PreviewError('agent_unavailable')
      if (target.state === 'auth_required') throw new PreviewError('auth_required')
      if (target.state === 'missing' || target.state === 'unavailable') {
        throw new PreviewError('agent_unavailable')
      }
      hostPick = {
        agentId: pick.agentId,
        model: pick.model,
        effort: pick.effort,
      }
    }
    const updated = await this.request<WireWorkflowEntry>(() =>
      this.context.port.request('workflows.pin', { workflowId, stepId, pick: hostPick }),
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

  private async startTask(req: Extract<ParsedRequest, { action: 'start' }>) {
    this.requireListedWorkflow(req.workflowId)
    // Authoritatively re-read the workflow and verify project + agent availability before start.
    const [rawRead, agents, projects] = await Promise.all([
      this.request(() =>
        this.context.port.request('workflows.read', { workflowId: req.workflowId }),
      ),
      this.fetchAgents(),
      this.fetchProjects(),
    ])
    if (!isRecord(rawRead)) throw new PreviewError('request_failed')
    const workflow = projectWorkflowEntry(rawRead.entry)
    if (!workflow || workflow.id !== req.workflowId) throw new PreviewError('request_failed')
    this.trackWorkflow(workflow)
    // Enforce host approval, enabled status, and clean validation before starting any task.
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

    // Never pass `ignorePlanLimits` or escalate `permissionMode`; keep options empty.
    const startParams: TaskStart = {
      projectPath: project.path,
      workflowId: req.workflowId,
      text: req.text,
      ...(req.title !== undefined ? { title: req.title } : {}),
      agentId: req.agentId,
      options: {},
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
}
