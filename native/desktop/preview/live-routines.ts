// Live routines service for GPUI --live mode. Translates validated UI actions into
// real host `routines.*` calls, verifies listed routine/run ownership on every targeted call,
// matches upstream confirmations (confirm delete only; runNow runs directly), preserves
// untouched host fields on partial updates, and projects credential-free payloads without
// swallowing failures.
import path from 'node:path'
import type { AgentStatus, HostEvent, Project, RoutineList } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { markdownFirstLine } from '@shared/markdown-line'
import { isWorkflowPermissionMode, type WorkflowPermissionMode } from '@shared/permission-modes'
import {
  canRunRoutines,
  effectiveRoutineReportPolicy,
  isActiveRun,
  isKeptRunSessions,
  isPermissionScope,
  isRoutineReportPolicy,
  isRunStatus,
  isRunTrigger,
  isSchedule,
  isTimeLimit,
  isTimeZone,
  PROMPT_CHARS,
  ROUTINE_ID,
  ROUTINE_NAME_CHARS,
  ROUTINE_OPTION_CHARS,
  ROUTINE_OPTION_LIMIT,
  ROUTINE_PATH_CHARS,
  ROUTINE_READ_ROOTS_LIMIT,
  type KeptRunSessions,
  type PermissionScope,
  type RoutineChanges,
  type RoutineDraft,
  type RoutineOption,
  type RoutineReportPolicy,
  type RoutineRun,
  type RoutineView,
  type RoutinesProblem,
  type RunPage,
  type RunStatus,
  type RunTrigger,
  type RunView,
  type Schedule,
  type TimeLimitMinutes,
} from '@shared/routines'
import { systemTimeZone, validateSchedule } from '@shared/schedule'
import type { AgentId } from '@shared/thread'
import type { ServiceContext } from './live-services'
import { parseEntryId, PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const MAX_DISPLAY_CHARS = 160
const MAX_SUMMARY_CHARS = 240
const MAX_ID_CHARS = 128

const LIST_KEYS = new Set(['action'])
const RUNS_KEYS = new Set(['action', 'routineId', 'before'])
const CREATE_KEYS = new Set(['action', 'draft'])
const UPDATE_KEYS = new Set(['action', 'routineId', 'changes'])
const TOGGLE_KEYS = new Set(['action', 'routineId', 'enabled'])
const DELETE_KEYS = new Set(['action', 'routineId', 'confirmed'])
const RUN_NOW_KEYS = new Set(['action', 'routineId', 'confirmed'])
const CANCEL_RUN_KEYS = new Set(['action', 'routineId', 'runId'])
const MARK_SEEN_KEYS = new Set(['action', 'routineId'])
const MARK_ALL_SEEN_KEYS = new Set(['action', 'routineIds'])
const READ_RUN_SESSION_KEYS = new Set(['action', 'routineId', 'sessionId'])
const ANSWER_CHANGE_KEYS = new Set(['action', 'sessionId', 'entryId', 'decision'])

const DRAFT_KEYS = new Set([
  'name',
  'prompt',
  'agentId',
  'projectPath',
  'readRoots',
  'botId',
  'inheritBotAgent',
  'schedule',
  'scope',
  'permissionMode',
  'allowSubsessions',
  'reportPolicy',
  'timeLimitMinutes',
  'keptRunSessions',
  'options',
])

const CHANGE_KEYS = new Set([
  'name',
  'prompt',
  'agentId',
  'projectPath',
  'readRoots',
  'botId',
  'inheritBotAgent',
  'schedule',
  'scope',
  'permissionMode',
  'allowSubsessions',
  'reportPolicy',
  'timeLimitMinutes',
  'keptRunSessions',
  'options',
  'enabled',
])

const SCHEDULE_KEYS: Readonly<Record<Schedule['kind'], ReadonlySet<string>>> = {
  once: new Set(['kind', 'at', 'timeZone']),
  every: new Set(['kind', 'minutes', 'from']),
  weekly: new Set(['kind', 'days', 'time', 'timeZone']),
  cron: new Set(['kind', 'expression', 'timeZone']),
}

const SCOPE_KEYS = new Set(['level', 'web'])
const OPTION_KEYS = new Set(['id', 'value'])

const RUN_REASONS = new Set(['overlap', 'plan_limit', 'bot_limit', 'bot_unavailable'] as const)
const ROUTINE_STATES = new Set(['on', 'off', 'done', 'paused'] as const)
const STOP_REASONS = new Set([
  'end_turn',
  'max_tokens',
  'max_turn_requests',
  'refusal',
  'cancelled',
  'error',
] as const)

export type WireAgentAvailability =
  'available' | 'unchecked' | 'missing' | 'auth_required' | 'unavailable'

export interface WireRoutineAgent {
  id: string
  name: string
  harnessId: string
  state: WireAgentAvailability
}

export interface WireRoutineProject {
  path: string
  name: string
  missing: boolean
}

export interface WireRoutinesProblem {
  reason: 'corrupt' | 'newer' | 'unreadable'
  backupName: string | null
}

export interface WireRoutinePause {
  agentId: string
  window: string
  usedPercent: number | null
  resetsAt: number | null
}

export interface WireRoutineRun {
  id: string
  routineId: string
  trigger: RunTrigger
  scheduledFor: number | null
  count: number
  status: RunStatus
  reason: 'overlap' | 'plan_limit' | 'bot_limit' | 'bot_unavailable' | null
  sessionId: string | null
  sessionTitle: string | null
  sessionArchived: boolean
  startedAt: number | null
  endedAt: number | null
  workingMs: number
  stopReason: string | null
  hasError: boolean
  summary: string | null
  changedFilesCount: number
  seen: boolean
}

export interface WireRoutine {
  id: string
  name: string
  prompt: string
  agentId: string
  projectPath: string | null
  projectName: string | null
  enabled: boolean
  state: 'on' | 'off' | 'done' | 'paused'
  schedule: Schedule
  scope: PermissionScope
  allowSubsessions: boolean
  reportPolicy: RoutineReportPolicy
  timeLimitMinutes: TimeLimitMinutes
  keptRunSessions: KeptRunSessions
  nextRunAt: number | null
  pause: WireRoutinePause | null
  activeRun: WireRoutineRun | null
  lastRun: WireRoutineRun | null
  unseen: { failed: number; ended: number }
  runs: number
  sessions: number
  createdAt: number
  updatedAt: number
  botId: string | null
  inheritBotAgent: boolean
  readRoots: string[]
  readRootsCount: number
  permissionMode: WorkflowPermissionMode | null
  optionsCount: number
}

export interface WireRoutineSnapshot {
  routines: WireRoutine[]
  problem: WireRoutinesProblem | null
  timeZone: string
  agents: WireRoutineAgent[]
  projects: WireRoutineProject[]
}

type RefreshOutcome =
  (WireRoutineSnapshot & { refreshed: true }) | { refreshed: false; refreshError: SafeErrorCode }

type ParsedRequest =
  | { action: 'list' }
  | { action: 'runs'; routineId: string; before?: number }
  | {
      action: 'create'
      draft: {
        name: string
        prompt: string
        agentId: AgentId
        projectPath: string | null
        readRoots?: string[]
        botId?: string | null
        inheritBotAgent?: boolean
        schedule: Schedule
        scope: PermissionScope
        permissionMode?: WorkflowPermissionMode | null
        allowSubsessions?: boolean
        reportPolicy?: RoutineReportPolicy
        timeLimitMinutes: TimeLimitMinutes
        keptRunSessions: KeptRunSessions
        options: RoutineOption[]
      }
    }
  | {
      action: 'update'
      routineId: string
      changes: {
        name?: string
        prompt?: string
        agentId?: AgentId
        projectPath?: string | null
        readRoots?: string[]
        botId?: string | null
        inheritBotAgent?: boolean
        schedule?: Schedule
        scope?: PermissionScope
        permissionMode?: WorkflowPermissionMode | null
        allowSubsessions?: boolean
        reportPolicy?: RoutineReportPolicy
        timeLimitMinutes?: TimeLimitMinutes
        keptRunSessions?: KeptRunSessions
        options?: RoutineOption[]
        enabled?: boolean
      }
    }
  | { action: 'toggle'; routineId: string; enabled: boolean }
  | { action: 'delete'; routineId: string }
  | { action: 'runNow'; routineId: string }
  | { action: 'cancelRun'; routineId: string; runId: string }
  | { action: 'markSeen'; routineId: string }
  | { action: 'markAllSeen'; routineIds: string[] }
  | { action: 'readRunSession'; routineId: string; sessionId: string }
  | {
      action: 'answerChange'
      sessionId: string
      entryId: string
      decision: 'confirm' | 'decline'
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
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasForbiddenMultiline(value: string): boolean {
  return /[\0\ud800-\udfff]/u.test(value)
}

function nonNegInt(value: unknown): number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : 0
}

function optTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function safeOneLine(value: unknown, maxLen: number): string | null {
  if (typeof value !== 'string') return null
  const clean = value
    .replace(/[\r\n\t]+/g, ' ')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, '')
    .trim()
  if (!clean) return null
  return clean.length > maxLen ? clean.slice(0, maxLen) : clean
}

function safeIdentifier(value: unknown, maxLen = MAX_ID_CHARS): string | null {
  if (typeof value !== 'string' || value.length === 0 || value.length > maxLen) return null
  if (hasForbiddenControl(value)) return null
  return value
}

function parseRoutineId(value: unknown): string {
  if (typeof value !== 'string' || !ROUTINE_ID.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseRunId(value: unknown): string {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) throw new PreviewError('invalid_request')
  return id
}

function parseAgentIdField(value: unknown): AgentId {
  if (typeof value !== 'string' || !isAgentId(value)) {
    throw new PreviewError('invalid_request')
  }
  if (!canRunRoutines(value) || harnessOf(value) === 'fake-agent') {
    throw new PreviewError('agent_unavailable')
  }
  return value
}

function parseRoutineNameField(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length > ROUTINE_NAME_CHARS ||
    hasForbiddenControl(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parsePromptField(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.trim().length === 0 ||
    value.length > PROMPT_CHARS ||
    hasForbiddenMultiline(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseScheduleField(value: unknown): Schedule {
  if (!isRecord(value) || !isSchedule(value)) {
    throw new PreviewError('invalid_request')
  }
  assertAllowedKeys(value, SCHEDULE_KEYS[value.kind])
  switch (value.kind) {
    case 'once':
      return {
        kind: 'once',
        at: value.at,
        ...(value.timeZone !== undefined ? { timeZone: value.timeZone } : {}),
      }
    case 'every':
      return { kind: 'every', minutes: value.minutes, from: value.from }
    case 'weekly':
      return {
        kind: 'weekly',
        days: [...value.days].sort((a, b) => a - b),
        time: value.time,
        ...(value.timeZone !== undefined ? { timeZone: value.timeZone } : {}),
      }
    case 'cron':
      return {
        kind: 'cron',
        expression: value.expression.trim(),
        ...(value.timeZone !== undefined ? { timeZone: value.timeZone } : {}),
      }
  }
}

function parseScopeField(value: unknown): PermissionScope {
  if (!isRecord(value) || !isPermissionScope(value)) {
    throw new PreviewError('invalid_request')
  }
  assertAllowedKeys(value, SCOPE_KEYS)
  return { level: value.level, web: value.web }
}

function parsePermissionModeField(value: unknown): WorkflowPermissionMode | null {
  if (value === null) return null
  if (typeof value === 'string' && isWorkflowPermissionMode(value)) return value
  throw new PreviewError('invalid_request')
}

function parseReportPolicyField(value: unknown): RoutineReportPolicy {
  if (!isRoutineReportPolicy(value)) throw new PreviewError('invalid_request')
  return value
}

function parseOptionsField(value: unknown): RoutineOption[] {
  if (value === undefined) return []
  if (!Array.isArray(value) || value.length > ROUTINE_OPTION_LIMIT) {
    throw new PreviewError('invalid_request')
  }
  const result: RoutineOption[] = []
  for (const item of value) {
    if (!isRecord(item)) throw new PreviewError('invalid_request')
    assertAllowedKeys(item, OPTION_KEYS)
    const id = item.id
    const v = item.value
    if (
      typeof id !== 'string' ||
      id.length === 0 ||
      id.length > ROUTINE_OPTION_CHARS ||
      hasForbiddenControl(id)
    ) {
      throw new PreviewError('invalid_request')
    }
    if (!(
      typeof v === 'boolean' ||
      (typeof v === 'string' && v.length <= ROUTINE_OPTION_CHARS && !hasForbiddenControl(v))
    )) {
      throw new PreviewError('invalid_request')
    }
    result.push({ id, value: v })
  }
  return result
}

function parseTimeLimitField(value: unknown): TimeLimitMinutes {
  if (!isTimeLimit(value)) throw new PreviewError('invalid_request')
  return value
}

function parseKeptRunSessionsField(value: unknown): KeptRunSessions {
  if (!isKeptRunSessions(value)) throw new PreviewError('invalid_request')
  return value
}

function mapAgentAvailability(state: unknown): WireAgentAvailability {
  switch (state) {
    case 'ready':
    case 'available':
      return 'available'
    case 'unchecked':
      return 'unchecked'
    case 'not_installed':
    case 'missing':
      return 'missing'
    case 'auth_required':
      return 'auth_required'
    default:
      return 'unavailable'
  }
}

function projectAgent(agent: unknown): WireRoutineAgent | null {
  if (!isRecord(agent)) throw new PreviewError('request_failed')
  const raw = agent as unknown as AgentStatus
  if (typeof raw.id !== 'string' || !isAgentId(raw.id)) {
    throw new PreviewError('request_failed')
  }
  if (raw.registered === false || raw.uninstalled || raw.hidden || raw.disabled) return null
  if (harnessOf(raw.id) === 'fake-agent' || !canRunRoutines(raw.id)) return null
  const name = safeOneLine(raw.name, MAX_DISPLAY_CHARS) ?? raw.id
  return {
    id: raw.id,
    name,
    harnessId: harnessOf(raw.id),
    state: mapAgentAvailability(raw.state),
  }
}

function projectProject(project: unknown): WireRoutineProject | null {
  if (!isRecord(project)) throw new PreviewError('request_failed')
  const raw = project as unknown as Project
  if (raw.archivedAt != null) return null
  if (typeof raw.path !== 'string' || raw.path.length === 0 || hasForbiddenControl(raw.path)) {
    throw new PreviewError('request_failed')
  }
  const name =
    safeOneLine(raw.name, MAX_DISPLAY_CHARS) ??
    safeOneLine(path.basename(raw.path), MAX_DISPLAY_CHARS) ??
    'Project'
  return {
    path: raw.path,
    name,
    missing: raw.missing === true,
  }
}

function projectProblem(problem: unknown): WireRoutinesProblem | null {
  if (problem === null || problem === undefined) return null
  if (!isRecord(problem)) throw new PreviewError('request_failed')
  const raw = problem as unknown as RoutinesProblem
  const reason = raw.reason === 'corrupt' || raw.reason === 'newer' ? raw.reason : 'unreadable'
  const backupName =
    typeof raw.backup === 'string' && raw.backup.trim().length > 0
      ? safeOneLine(path.basename(raw.backup), MAX_DISPLAY_CHARS)
      : null
  return { reason, backupName }
}

function projectSchedule(schedule: Schedule): Schedule {
  switch (schedule.kind) {
    case 'once':
      return {
        kind: 'once',
        at: schedule.at,
        ...(schedule.timeZone && isTimeZone(schedule.timeZone)
          ? { timeZone: schedule.timeZone }
          : {}),
      }
    case 'every':
      return {
        kind: 'every',
        minutes: schedule.minutes,
        from: schedule.from,
      }
    case 'weekly':
      return {
        kind: 'weekly',
        days: [...schedule.days],
        time: schedule.time,
        ...(schedule.timeZone && isTimeZone(schedule.timeZone)
          ? { timeZone: schedule.timeZone }
          : {}),
      }
    case 'cron':
      return {
        kind: 'cron',
        expression: schedule.expression,
        ...(schedule.timeZone && isTimeZone(schedule.timeZone)
          ? { timeZone: schedule.timeZone }
          : {}),
      }
  }
}

function projectRun(run: unknown): WireRoutineRun | null {
  if (!isRecord(run)) return null
  const raw = run as unknown as RoutineRun | RunView
  if (typeof raw.id !== 'string' || typeof raw.routineId !== 'string') return null
  if (!isRunTrigger(raw.trigger) || !isRunStatus(raw.status)) return null
  const id = safeIdentifier(raw.id)
  const routineId = ROUTINE_ID.test(raw.routineId) ? raw.routineId : null
  if (!id || !routineId) return null
  const reason =
    typeof raw.reason === 'string' &&
    RUN_REASONS.has(raw.reason as NonNullable<WireRoutineRun['reason']>)
      ? (raw.reason as NonNullable<WireRoutineRun['reason']>)
      : null
  const sessionId = raw.sessionId ? safeIdentifier(raw.sessionId) : null
  const sessionTitle =
    'session' in raw && raw.session ? safeOneLine(raw.session.title, MAX_DISPLAY_CHARS) : null
  const sessionArchived = 'session' in raw && raw.session ? raw.session.archivedAt != null : false
  const stopReason =
    typeof raw.stopReason === 'string' && STOP_REASONS.has(raw.stopReason as 'end_turn')
      ? raw.stopReason
      : null
  const summary =
    typeof raw.output === 'string' && raw.output.trim().length > 0
      ? safeOneLine(markdownFirstLine(raw.output), MAX_SUMMARY_CHARS)
      : null
  return {
    id,
    routineId,
    trigger: raw.trigger,
    scheduledFor: optTimestamp(raw.scheduledFor),
    count: Math.max(1, nonNegInt(raw.count)),
    status: raw.status,
    reason,
    sessionId,
    sessionTitle,
    sessionArchived,
    startedAt: optTimestamp(raw.startedAt),
    endedAt: optTimestamp(raw.endedAt),
    workingMs: nonNegInt(raw.workingMs),
    stopReason,
    // Never forward raw host error.message or error.detail strings over the desktop pipe.
    hasError: raw.error !== null && raw.error !== undefined,
    summary,
    changedFilesCount: Array.isArray(raw.changedFiles) ? raw.changedFiles.length : 0,
    seen: raw.seen === true,
  }
}

function projectPause(pause: RoutineView['pause']): WireRoutinePause | null {
  if (!pause || typeof pause !== 'object') return null
  if (typeof pause.agentId !== 'string' || !isAgentId(pause.agentId)) return null
  const window = safeOneLine(pause.window, 64)
  if (!window) return null
  const usedPercent =
    typeof pause.usedPercent === 'number' && Number.isFinite(pause.usedPercent)
      ? Math.max(0, Math.min(100, pause.usedPercent))
      : null
  return {
    agentId: pause.agentId,
    window,
    usedPercent,
    resetsAt: optTimestamp(pause.resetsAt),
  }
}

function projectRoutine(
  routine: unknown,
  projectNames: ReadonlyMap<string, string>,
): WireRoutine | null {
  if (!isRecord(routine)) return null
  const raw = routine as unknown as RoutineView
  if (typeof raw.id !== 'string' || !ROUTINE_ID.test(raw.id)) return null
  if (typeof raw.agentId !== 'string' || !isAgentId(raw.agentId)) return null
  if (!raw.trigger || raw.trigger.kind !== 'schedule' || !isSchedule(raw.trigger.schedule)) {
    return null
  }
  if (!isPermissionScope(raw.scope)) return null
  if (!isTimeLimit(raw.timeLimitMinutes) || !isKeptRunSessions(raw.keptRunSessions)) return null

  const activeRun =
    raw.activeRun === null || raw.activeRun === undefined ? null : projectRun(raw.activeRun)
  if (raw.activeRun != null && (!activeRun || activeRun.routineId !== raw.id)) return null
  const lastRun = raw.lastRun === null || raw.lastRun === undefined ? null : projectRun(raw.lastRun)
  if (raw.lastRun != null && (!lastRun || lastRun.routineId !== raw.id)) return null

  const state = ROUTINE_STATES.has(raw.state) ? raw.state : raw.enabled ? 'on' : 'off'
  const projectPath =
    typeof raw.projectPath === 'string' &&
    raw.projectPath.length > 0 &&
    !hasForbiddenControl(raw.projectPath)
      ? raw.projectPath
      : null
  const projectName =
    projectPath === null
      ? null
      : (projectNames.get(projectPath) ??
        safeOneLine(path.basename(projectPath), MAX_DISPLAY_CHARS) ??
        'Project')
  const name = safeOneLine(raw.name, ROUTINE_NAME_CHARS) ?? ''
  const prompt =
    typeof raw.prompt === 'string' && !hasForbiddenMultiline(raw.prompt)
      ? raw.prompt.slice(0, PROMPT_CHARS)
      : ''
  const botId = raw.botId ? safeIdentifier(raw.botId) : null
  const permissionMode =
    raw.permissionMode && isWorkflowPermissionMode(raw.permissionMode) ? raw.permissionMode : null
  const reportPolicy = effectiveRoutineReportPolicy(
    isRoutineReportPolicy(raw.reportPolicy) ? raw.reportPolicy : undefined,
  )

  const readRoots = Array.isArray(raw.readRoots)
    ? raw.readRoots
        .filter((item): item is string => typeof item === 'string' && !hasForbiddenControl(item))
        .map((item) => item.trim())
        .filter((item) => item.length > 0 && item.length <= ROUTINE_PATH_CHARS)
        .slice(0, ROUTINE_READ_ROOTS_LIMIT)
    : []

  return {
    id: raw.id,
    name,
    prompt,
    agentId: raw.agentId,
    projectPath,
    projectName,
    enabled: raw.enabled === true,
    state,
    schedule: projectSchedule(raw.trigger.schedule),
    scope: { level: raw.scope.level, web: raw.scope.web },
    allowSubsessions: raw.allowSubsessions === true,
    reportPolicy,
    timeLimitMinutes: raw.timeLimitMinutes,
    keptRunSessions: raw.keptRunSessions,
    nextRunAt: optTimestamp(raw.nextRunAt),
    pause: projectPause(raw.pause),
    activeRun,
    lastRun,
    unseen: {
      failed: nonNegInt(raw.unseen?.failed),
      ended: nonNegInt(raw.unseen?.ended),
    },
    runs: nonNegInt(raw.runs),
    sessions: nonNegInt(raw.sessions),
    createdAt: nonNegInt(raw.createdAt),
    updatedAt: nonNegInt(raw.updatedAt),
    botId,
    inheritBotAgent: raw.inheritBotAgent === true && botId !== null,
    readRoots,
    readRootsCount: readRoots.length,
    permissionMode,
    optionsCount: Array.isArray(raw.options) ? raw.options.length : 0,
  }
}

export class RoutinesService {
  private closed = false
  private projectNames = new Map<string, string>()
  private hostTimeZone: string | undefined
  /** Routines observed from authoritative host listings/events; gates all targeted operations. */
  private knownRoutines = new Map<string, WireRoutine>()
  /** Active runs mapped by runId -> routineId, derived from authoritative listings/events. */
  private activeRuns = new Map<string, string>()
  private knownRunSessions = new Map<string, Set<string>>()

  constructor(private readonly context: ServiceContext) {}

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('request_failed')
    const req = this.parseRequest(data)
    switch (req.action) {
      case 'list':
        return { action: 'list', ...(await this.fetchSnapshot()) }
      case 'runs':
        return this.fetchRuns(req.routineId, req.before)
      case 'create':
        return this.createRoutine(req.draft)
      case 'update':
        return this.updateRoutine(req.routineId, req.changes)
      case 'toggle':
        return this.toggleRoutine(req.routineId, req.enabled)
      case 'delete':
        return this.deleteRoutine(req.routineId)
      case 'runNow':
        return this.runRoutineNow(req.routineId)
      case 'cancelRun':
        return this.cancelRun(req.routineId, req.runId)
      case 'markSeen':
        return this.markSeen(req.routineId)
      case 'markAllSeen':
        return this.markAllSeen(req.routineIds)
      case 'readRunSession':
        return this.readRunSession(req.routineId, req.sessionId)
      case 'answerChange':
        return this.answerChange(req.sessionId, req.entryId, req.decision)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    switch (event.type) {
      case 'routine.changed': {
        const routine = projectRoutine(event.routine, this.projectNames)
        if (routine) {
          this.trackRoutine(routine)
          this.context.emit(0, { event: 'changed', routine })
        }
        break
      }
      case 'routine.removed': {
        if (typeof event.routineId === 'string' && ROUTINE_ID.test(event.routineId)) {
          this.untrackRoutine(event.routineId)
          this.context.emit(0, { event: 'removed', routineId: event.routineId })
        }
        break
      }
      case 'routine.run': {
        const run = projectRun(event.run)
        if (run) {
          this.trackRun(run)
          this.context.emit(0, { event: 'run', run })
        }
        break
      }
      default:
        break
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.knownRoutines.clear()
    this.activeRuns.clear()
    this.knownRunSessions.clear()
  }

  private rememberRunSession(routineId: string, sessionId: string | null): void {
    if (!sessionId) return
    let set = this.knownRunSessions.get(routineId)
    if (!set) {
      set = new Set<string>()
      this.knownRunSessions.set(routineId, set)
    }
    set.add(sessionId)
  }

  private trackRoutine(routine: WireRoutine): void {
    this.knownRoutines.set(routine.id, routine)
    for (const [runId, owner] of this.activeRuns) {
      if (owner === routine.id) this.activeRuns.delete(runId)
    }
    if (routine.activeRun && isActiveRun(routine.activeRun.status)) {
      this.activeRuns.set(routine.activeRun.id, routine.id)
    }
    this.rememberRunSession(routine.id, routine.activeRun?.sessionId ?? null)
    this.rememberRunSession(routine.id, routine.lastRun?.sessionId ?? null)
  }

  private untrackRoutine(routineId: string): void {
    this.knownRoutines.delete(routineId)
    this.knownRunSessions.delete(routineId)
    for (const [runId, owner] of this.activeRuns) {
      if (owner === routineId) this.activeRuns.delete(runId)
    }
  }

  private trackRun(run: WireRoutineRun): void {
    this.rememberRunSession(run.routineId, run.sessionId)
    if (isActiveRun(run.status)) {
      this.activeRuns.set(run.id, run.routineId)
      const existing = this.knownRoutines.get(run.routineId)
      if (existing) existing.activeRun = run
    } else {
      if (this.activeRuns.get(run.id) === run.routineId) {
        this.activeRuns.delete(run.id)
      }
      const existing = this.knownRoutines.get(run.routineId)
      if (existing && existing.activeRun?.id === run.id) {
        existing.activeRun = null
        existing.lastRun = run
      }
    }
  }

  private requireListedRoutine(routineId: string): WireRoutine {
    const routine = this.knownRoutines.get(routineId)
    if (!routine) throw new PreviewError('not_found')
    return routine
  }

  private requireListedActiveRun(routineId: string, runId: string): void {
    const routine = this.requireListedRoutine(routineId)
    const owner = this.activeRuns.get(runId)
    if (owner !== routineId && routine.activeRun?.id !== runId) {
      throw new PreviewError('not_found')
    }
  }

  private parseProjectPath(value: unknown): string | null {
    if (value === null) return null
    if (typeof value !== 'string' || value.trim().length === 0) {
      throw new PreviewError('invalid_path')
    }
    return this.context.project(value)
  }

  private parseReadRoots(value: unknown): string[] {
    if (!Array.isArray(value) || value.length > ROUTINE_READ_ROOTS_LIMIT) {
      throw new PreviewError('invalid_request')
    }
    const seen = new Set<string>()
    const out: string[] = []
    for (const item of value) {
      if (
        typeof item !== 'string' ||
        item.trim().length === 0 ||
        item.length > ROUTINE_PATH_CHARS ||
        hasForbiddenControl(item)
      ) {
        throw new PreviewError('invalid_request')
      }
      const trimmed = item.trim()
      if (!path.isAbsolute(trimmed)) {
        throw new PreviewError('invalid_request')
      }
      if (!seen.has(trimmed)) {
        seen.add(trimmed)
        out.push(trimmed)
      }
    }
    return out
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
      case 'runs': {
        assertAllowedKeys(data, RUNS_KEYS)
        const routineId = parseRoutineId(data.routineId)
        let before: number | undefined
        if (data.before !== undefined) {
          if (
            typeof data.before !== 'number' ||
            !Number.isSafeInteger(data.before) ||
            data.before < 0
          ) {
            throw new PreviewError('invalid_request')
          }
          before = data.before
        }
        return { action: 'runs', routineId, ...(before !== undefined ? { before } : {}) }
      }
      case 'create': {
        assertAllowedKeys(data, CREATE_KEYS)
        if (!isRecord(data.draft)) throw new PreviewError('invalid_request')
        const raw = data.draft
        assertAllowedKeys(raw, DRAFT_KEYS)
        const name = raw.name === undefined ? '' : parseRoutineNameField(raw.name)
        const prompt = parsePromptField(raw.prompt)
        const agentId = parseAgentIdField(raw.agentId)
        const projectPath = this.parseProjectPath(raw.projectPath)
        const readRoots =
          raw.readRoots === undefined ? undefined : this.parseReadRoots(raw.readRoots)
        let botId: string | null | undefined
        if (raw.botId !== undefined) {
          if (raw.botId === null || raw.botId === '') botId = null
          else {
            const clean = safeIdentifier(raw.botId)
            if (!clean) throw new PreviewError('invalid_request')
            botId = clean
          }
        }
        if (raw.inheritBotAgent !== undefined && typeof raw.inheritBotAgent !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const schedule = parseScheduleField(raw.schedule)
        const scope = parseScopeField(raw.scope)
        const permissionMode =
          raw.permissionMode === undefined
            ? undefined
            : parsePermissionModeField(raw.permissionMode)
        if (raw.allowSubsessions !== undefined && typeof raw.allowSubsessions !== 'boolean') {
          throw new PreviewError('invalid_request')
        }
        const reportPolicy =
          raw.reportPolicy === undefined ? undefined : parseReportPolicyField(raw.reportPolicy)
        const timeLimitMinutes = parseTimeLimitField(raw.timeLimitMinutes)
        const keptRunSessions = parseKeptRunSessionsField(raw.keptRunSessions)
        const options = parseOptionsField(raw.options)
        return {
          action: 'create',
          draft: {
            name,
            prompt,
            agentId,
            projectPath,
            ...(readRoots !== undefined ? { readRoots } : {}),
            ...(botId !== undefined ? { botId } : {}),
            ...(raw.inheritBotAgent !== undefined ? { inheritBotAgent: raw.inheritBotAgent } : {}),
            schedule,
            scope,
            ...(permissionMode !== undefined ? { permissionMode } : {}),
            ...(raw.allowSubsessions !== undefined
              ? { allowSubsessions: raw.allowSubsessions }
              : {}),
            ...(reportPolicy !== undefined ? { reportPolicy } : {}),
            timeLimitMinutes,
            keptRunSessions,
            options,
          },
        }
      }
      case 'update': {
        assertAllowedKeys(data, UPDATE_KEYS)
        const routineId = parseRoutineId(data.routineId)
        if (!isRecord(data.changes)) throw new PreviewError('invalid_request')
        const raw = data.changes
        assertAllowedKeys(raw, CHANGE_KEYS)
        if (Object.keys(raw).length === 0) throw new PreviewError('invalid_request')

        const changes: Extract<ParsedRequest, { action: 'update' }>['changes'] = {}
        if ('name' in raw) changes.name = parseRoutineNameField(raw.name)
        if ('prompt' in raw) changes.prompt = parsePromptField(raw.prompt)
        if ('agentId' in raw) changes.agentId = parseAgentIdField(raw.agentId)
        if ('projectPath' in raw) changes.projectPath = this.parseProjectPath(raw.projectPath)
        if ('readRoots' in raw) changes.readRoots = this.parseReadRoots(raw.readRoots)
        if ('botId' in raw) {
          if (raw.botId === null || raw.botId === '') changes.botId = null
          else {
            const clean = safeIdentifier(raw.botId)
            if (!clean) throw new PreviewError('invalid_request')
            changes.botId = clean
          }
        }
        if ('inheritBotAgent' in raw) {
          if (typeof raw.inheritBotAgent !== 'boolean') throw new PreviewError('invalid_request')
          changes.inheritBotAgent = raw.inheritBotAgent
        }
        if ('schedule' in raw) changes.schedule = parseScheduleField(raw.schedule)
        if ('scope' in raw) changes.scope = parseScopeField(raw.scope)
        if ('permissionMode' in raw) {
          changes.permissionMode = parsePermissionModeField(raw.permissionMode)
        }
        if ('allowSubsessions' in raw) {
          if (typeof raw.allowSubsessions !== 'boolean') throw new PreviewError('invalid_request')
          changes.allowSubsessions = raw.allowSubsessions
        }
        if ('reportPolicy' in raw) {
          changes.reportPolicy = parseReportPolicyField(raw.reportPolicy)
        }
        if ('timeLimitMinutes' in raw) {
          changes.timeLimitMinutes = parseTimeLimitField(raw.timeLimitMinutes)
        }
        if ('keptRunSessions' in raw) {
          changes.keptRunSessions = parseKeptRunSessionsField(raw.keptRunSessions)
        }
        if ('options' in raw) {
          changes.options = parseOptionsField(raw.options)
        }
        if ('enabled' in raw) {
          if (typeof raw.enabled !== 'boolean') throw new PreviewError('invalid_request')
          changes.enabled = raw.enabled
        }
        return { action: 'update', routineId, changes }
      }
      case 'toggle': {
        assertAllowedKeys(data, TOGGLE_KEYS)
        const routineId = parseRoutineId(data.routineId)
        if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
        return { action: 'toggle', routineId, enabled: data.enabled }
      }
      case 'delete': {
        assertAllowedKeys(data, DELETE_KEYS)
        const routineId = parseRoutineId(data.routineId)
        if (data.confirmed !== true) throw new PreviewError('invalid_request')
        return { action: 'delete', routineId }
      }
      case 'runNow': {
        assertAllowedKeys(data, RUN_NOW_KEYS)
        const routineId = parseRoutineId(data.routineId)
        if (data.confirmed !== undefined && data.confirmed !== true) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'runNow', routineId }
      }
      case 'cancelRun': {
        assertAllowedKeys(data, CANCEL_RUN_KEYS)
        const routineId = parseRoutineId(data.routineId)
        const runId = parseRunId(data.runId)
        return { action: 'cancelRun', routineId, runId }
      }
      case 'markSeen': {
        assertAllowedKeys(data, MARK_SEEN_KEYS)
        const routineId = parseRoutineId(data.routineId)
        return { action: 'markSeen', routineId }
      }
      case 'markAllSeen': {
        assertAllowedKeys(data, MARK_ALL_SEEN_KEYS)
        if (
          !Array.isArray(data.routineIds) ||
          data.routineIds.length === 0 ||
          data.routineIds.length > 200
        ) {
          throw new PreviewError('invalid_request')
        }
        const seen = new Set<string>()
        const routineIds: string[] = []
        for (const item of data.routineIds) {
          const id = parseRoutineId(item)
          if (!seen.has(id)) {
            seen.add(id)
            routineIds.push(id)
          }
        }
        return { action: 'markAllSeen', routineIds }
      }
      case 'readRunSession': {
        assertAllowedKeys(data, READ_RUN_SESSION_KEYS)
        const routineId = parseRoutineId(data.routineId)
        const sessionId = safeIdentifier(data.sessionId)
        if (!sessionId) throw new PreviewError('invalid_request')
        return { action: 'readRunSession', routineId, sessionId }
      }
      case 'answerChange': {
        assertAllowedKeys(data, ANSWER_CHANGE_KEYS)
        const sessionId = safeIdentifier(data.sessionId)
        const entryId = parseRunId(data.entryId)
        if (!sessionId || (data.decision !== 'confirm' && data.decision !== 'decline')) {
          throw new PreviewError('invalid_request')
        }
        return { action: 'answerChange', sessionId, entryId, decision: data.decision }
      }
      default:
        throw new PreviewError('unsupported_op')
    }
  }

  private async request<T>(fn: () => Promise<T>): Promise<T> {
    try {
      return await fn()
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async fetchAgents(): Promise<WireRoutineAgent[]> {
    const raw = await this.request(() => this.context.port.request('agents.list', undefined))
    if (!Array.isArray(raw)) throw new PreviewError('request_failed')
    const agents: WireRoutineAgent[] = []
    for (const item of raw) {
      const projected = projectAgent(item)
      if (projected) agents.push(projected)
    }
    return agents
  }

  private async fetchProjects(): Promise<WireRoutineProject[]> {
    const raw = await this.request(() => this.context.port.request('projects.list', undefined))
    if (!Array.isArray(raw)) throw new PreviewError('request_failed')
    const projects: WireRoutineProject[] = []
    for (const item of raw) {
      const projected = projectProject(item)
      if (projected) projects.push(projected)
    }
    this.projectNames = new Map(projects.map((p) => [p.path, p.name]))
    return projects
  }

  private async verifyAgentAvailable(agentId: AgentId): Promise<void> {
    const agents = await this.fetchAgents()
    if (!agents.some((agent) => agent.id === agentId)) {
      throw new PreviewError('agent_unavailable')
    }
  }

  private validateScheduleNow(schedule: Schedule, timeZone: string): void {
    const problem = validateSchedule(schedule, Date.now(), timeZone)
    if (problem !== null) throw new PreviewError('invalid_request')
  }

  private async fetchSnapshot(): Promise<WireRoutineSnapshot> {
    const [list, agents, projects] = await Promise.all([
      this.request<RoutineList>(() => this.context.port.request('routines.list', undefined)),
      this.fetchAgents(),
      this.fetchProjects(),
    ])
    if (!isRecord(list) || !Array.isArray(list.routines)) {
      throw new PreviewError('request_failed')
    }
    const timeZone =
      typeof list.timeZone === 'string' && isTimeZone(list.timeZone)
        ? list.timeZone
        : systemTimeZone()
    const problem = projectProblem(list.problem)
    const routines: WireRoutine[] = []
    for (const raw of list.routines) {
      const projected = projectRoutine(raw, this.projectNames)
      if (!projected) throw new PreviewError('request_failed')
      routines.push(projected)
    }
    this.hostTimeZone = timeZone
    this.knownRoutines.clear()
    this.activeRuns.clear()
    for (const routine of routines) this.trackRoutine(routine)
    return { routines, problem, timeZone, agents, projects }
  }

  private async refreshAfterMutation(): Promise<RefreshOutcome> {
    try {
      const snapshot = await this.fetchSnapshot()
      return { ...snapshot, refreshed: true }
    } catch (error: unknown) {
      return {
        refreshed: false,
        refreshError: toSafeErrorCode(error, 'request_failed'),
      }
    }
  }

  private async fetchRuns(routineId: string, before?: number) {
    this.requireListedRoutine(routineId)
    const page = await this.request<RunPage>(() =>
      this.context.port.request(
        'routines.runs',
        before === undefined ? { routineId } : { routineId, before },
      ),
    )
    if (!isRecord(page) || !Array.isArray(page.runs)) {
      throw new PreviewError('request_failed')
    }
    if (
      page.older !== null &&
      page.older !== undefined &&
      (typeof page.older !== 'number' || !Number.isSafeInteger(page.older) || page.older < 0)
    ) {
      throw new PreviewError('request_failed')
    }
    const runs: WireRoutineRun[] = []
    for (const raw of page.runs) {
      const projected = projectRun(raw)
      if (!projected || projected.routineId !== routineId) {
        throw new PreviewError('request_failed')
      }
      if (isActiveRun(projected.status)) {
        this.activeRuns.set(projected.id, routineId)
      }
      this.rememberRunSession(routineId, projected.sessionId)
      runs.push(projected)
    }
    return { action: 'runs', routineId, runs, older: page.older ?? null }
  }

  private async createRoutine(draft: Extract<ParsedRequest, { action: 'create' }>['draft']) {
    this.validateScheduleNow(draft.schedule, this.hostTimeZone ?? systemTimeZone())
    await this.verifyAgentAvailable(draft.agentId)
    const payload: RoutineDraft = {
      name: draft.name,
      prompt: draft.prompt,
      agentId: draft.agentId,
      projectPath: draft.projectPath,
      ...(draft.readRoots !== undefined ? { readRoots: draft.readRoots } : {}),
      ...(draft.botId !== undefined ? { botId: draft.botId } : {}),
      ...(draft.inheritBotAgent !== undefined ? { inheritBotAgent: draft.inheritBotAgent } : {}),
      options: draft.options,
      trigger: { kind: 'schedule', schedule: draft.schedule },
      scope: draft.scope,
      ...(draft.permissionMode !== undefined ? { permissionMode: draft.permissionMode } : {}),
      ...(draft.allowSubsessions !== undefined ? { allowSubsessions: draft.allowSubsessions } : {}),
      ...(draft.reportPolicy !== undefined ? { reportPolicy: draft.reportPolicy } : {}),
      timeLimitMinutes: draft.timeLimitMinutes,
      keptRunSessions: draft.keptRunSessions,
    }
    const created = await this.request<RoutineView>(() =>
      this.context.port.request('routines.create', payload),
    )
    const routine = projectRoutine(created, this.projectNames)
    if (!routine) throw new PreviewError('request_failed')
    this.trackRoutine(routine)
    const refresh = await this.refreshAfterMutation()
    return { action: 'create', routine, ...refresh }
  }

  private async updateRoutine(
    routineId: string,
    changes: Extract<ParsedRequest, { action: 'update' }>['changes'],
  ) {
    this.requireListedRoutine(routineId)
    if (changes.schedule !== undefined) {
      this.validateScheduleNow(changes.schedule, this.hostTimeZone ?? systemTimeZone())
    }
    if (changes.agentId !== undefined) {
      await this.verifyAgentAvailable(changes.agentId)
    }
    // Forward ONLY explicitly edited keys so unknown/advanced host fields
    // (botId, inheritBotAgent, readRoots, permissionMode, options, etc.) stay intact.
    const hostChanges: RoutineChanges = {}
    if (changes.name !== undefined) hostChanges.name = changes.name
    if (changes.prompt !== undefined) hostChanges.prompt = changes.prompt
    if (changes.agentId !== undefined) hostChanges.agentId = changes.agentId
    if (changes.projectPath !== undefined) hostChanges.projectPath = changes.projectPath
    if (changes.readRoots !== undefined) hostChanges.readRoots = changes.readRoots
    if (changes.botId !== undefined) hostChanges.botId = changes.botId
    if (changes.inheritBotAgent !== undefined) {
      hostChanges.inheritBotAgent = changes.inheritBotAgent
    }
    if (changes.schedule !== undefined) {
      hostChanges.trigger = { kind: 'schedule', schedule: changes.schedule }
    }
    if (changes.scope !== undefined) hostChanges.scope = changes.scope
    if (changes.permissionMode !== undefined) hostChanges.permissionMode = changes.permissionMode
    if (changes.allowSubsessions !== undefined) {
      hostChanges.allowSubsessions = changes.allowSubsessions
    }
    if (changes.reportPolicy !== undefined) hostChanges.reportPolicy = changes.reportPolicy
    if (changes.timeLimitMinutes !== undefined) {
      hostChanges.timeLimitMinutes = changes.timeLimitMinutes
    }
    if (changes.keptRunSessions !== undefined) {
      hostChanges.keptRunSessions = changes.keptRunSessions
    }
    if (changes.options !== undefined) hostChanges.options = changes.options
    if (changes.enabled !== undefined) hostChanges.enabled = changes.enabled

    const updated = await this.request<RoutineView>(() =>
      this.context.port.request('routines.update', { routineId, changes: hostChanges }),
    )
    const routine = projectRoutine(updated, this.projectNames)
    if (!routine || routine.id !== routineId) throw new PreviewError('request_failed')
    this.trackRoutine(routine)
    const refresh = await this.refreshAfterMutation()
    return { action: 'update', routine, ...refresh }
  }

  private async toggleRoutine(routineId: string, enabled: boolean) {
    this.requireListedRoutine(routineId)
    const updated = await this.request<RoutineView>(() =>
      this.context.port.request('routines.update', { routineId, changes: { enabled } }),
    )
    const routine = projectRoutine(updated, this.projectNames)
    if (!routine || routine.id !== routineId) throw new PreviewError('request_failed')
    this.trackRoutine(routine)
    const refresh = await this.refreshAfterMutation()
    return { action: 'toggle', routine, ...refresh }
  }

  private async deleteRoutine(routineId: string) {
    this.requireListedRoutine(routineId)
    await this.request<void>(() => this.context.port.request('routines.delete', { routineId }))
    this.untrackRoutine(routineId)
    const refresh = await this.refreshAfterMutation()
    return { action: 'delete', routineId, ...refresh }
  }

  private async runRoutineNow(routineId: string) {
    this.requireListedRoutine(routineId)
    const run = await this.request<RoutineRun>(() =>
      this.context.port.request('routines.runNow', { routineId }),
    )
    const projected = projectRun(run)
    if (!projected || projected.routineId !== routineId) {
      throw new PreviewError('request_failed')
    }
    this.trackRun(projected)
    const refresh = await this.refreshAfterMutation()
    return { action: 'runNow', routineId, run: projected, ...refresh }
  }

  private async cancelRun(routineId: string, runId: string) {
    this.requireListedActiveRun(routineId, runId)
    await this.request<void>(() => this.context.port.request('routines.cancelRun', { runId }))
    this.activeRuns.delete(runId)
    const refresh = await this.refreshAfterMutation()
    return { action: 'cancelRun', routineId, runId, ...refresh }
  }

  private async markSeen(routineId: string) {
    this.requireListedRoutine(routineId)
    await this.request<void>(() => this.context.port.request('routines.markSeen', { routineId }))
    const refresh = await this.refreshAfterMutation()
    return { action: 'markSeen', routineId, ...refresh }
  }

  private async markAllSeen(routineIds: string[]) {
    for (const routineId of routineIds) {
      this.requireListedRoutine(routineId)
    }
    await this.request<void>(async () => {
      await Promise.all(
        routineIds.map((routineId) =>
          this.context.port.request('routines.markSeen', { routineId }),
        ),
      )
    })
    const refresh = await this.refreshAfterMutation()
    return { action: 'markAllSeen', routineIds, ...refresh }
  }

  private async readRunSession(routineId: string, sessionId: string) {
    this.requireListedRoutine(routineId)
    let owned = this.knownRunSessions.get(routineId)?.has(sessionId) === true
    if (!owned) {
      await this.fetchRuns(routineId)
      owned = this.knownRunSessions.get(routineId)?.has(sessionId) === true
    }
    if (!owned) throw new PreviewError('not_found')
    const raw = await this.request<unknown>(() =>
      this.context.port.request('sessions.snapshot', { sessionId }),
    )
    if (!isRecord(raw)) throw new PreviewError('request_failed')
    const sess = isRecord(raw.session) ? raw.session : null
    const title = sess ? (safeOneLine(sess.title, MAX_DISPLAY_CHARS) ?? '') : ''
    const status = sess ? (safeOneLine(sess.status, 40) ?? 'ready') : 'ready'
    const archived = sess?.archivedAt !== undefined && sess?.archivedAt !== null
    const rawEntries = Array.isArray(raw.entries) ? raw.entries : []
    const entries: {
      id: string
      role: 'user' | 'kettu' | 'assistant' | 'thought' | 'tool' | 'notice'
      text: string
      at: number | null
    }[] = []
    for (const item of rawEntries.slice(-60)) {
      if (!isRecord(item) || typeof item.kind !== 'string') continue
      const id = safeIdentifier(item.id) ?? `e-${entries.length}`
      const at = optTimestamp(item.at)
      if (item.kind === 'user' && Array.isArray(item.content)) {
        const parts: string[] = []
        for (const p of item.content) {
          if (isRecord(p) && p.type === 'text' && typeof p.text === 'string') {
            const cleaned = p.text
              .replace(/[\0\ud800-\udfff]/gu, '')
              .trim()
              .slice(0, 2000)
            if (cleaned) parts.push(cleaned)
          }
        }
        const text = parts.join('\n').trim()
        if (text) entries.push({ id, role: item.kettu === true ? 'kettu' : 'user', text, at })
      } else if (item.kind === 'agent' && typeof item.markdown === 'string') {
        const text = item.markdown
          .replace(/[\0\ud800-\udfff]/gu, '')
          .trim()
          .slice(0, 2000)
        if (text) entries.push({ id, role: 'assistant', text, at })
      } else if (item.kind === 'thought' && typeof item.markdown === 'string') {
        const text = item.markdown
          .replace(/[\0\ud800-\udfff]/gu, '')
          .trim()
          .slice(0, 600)
        if (text) entries.push({ id, role: 'thought', text, at })
      } else if (item.kind === 'tool') {
        const name =
          safeOneLine(item.title, 120) ??
          safeOneLine(item.name, 120) ??
          safeOneLine(item.toolName, 120) ??
          'Tool'
        const st = safeOneLine(item.status, 32)
        entries.push({ id, role: 'tool', text: st ? `${name} (${st})` : name, at })
      } else if (item.kind === 'notice') {
        const nTitle = safeOneLine(item.title, 160) ?? ''
        const nDesc =
          typeof item.description === 'string'
            ? item.description
                .replace(/[\0\ud800-\udfff]/gu, '')
                .trim()
                .slice(0, 400)
            : ''
        const text = [nTitle, nDesc].filter(Boolean).join('\n')
        if (text) entries.push({ id, role: 'notice', text, at })
      }
    }
    return {
      action: 'readRunSession',
      routineId,
      sessionId,
      title,
      status,
      archived,
      totalEntries: rawEntries.length,
      entries,
    }
  }

  private async answerChange(sessionId: string, entryId: string, decision: 'confirm' | 'decline') {
    await this.request<void>(() =>
      this.context.port.request('routines.answerChange', { sessionId, entryId, decision }),
    )
    const refresh = await this.refreshAfterMutation()
    return { action: 'answerChange', sessionId, entryId, decision, ...refresh }
  }
}
