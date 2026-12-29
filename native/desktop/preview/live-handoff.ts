// Live handoff service for GPUI --live mode: inspects real local agent targets,
// delegation eligibility, cross-host paired computers, and native session
// branches (Pi), then performs host-reverified, explicitly confirmed
// switchAgent / delegate / crossHostDelegate / switchBranch actions without
// accepting arbitrary IDs, scripts, paths, or routing overrides.
import type {
  AgentStatus,
  DelegateAgentsResult,
  DelegateAgentStatus,
  DelegateTargetAgent,
  DelegateUnavailableReason,
  HostEvent,
  SessionBranchesResult,
  SessionBranchNode,
  SessionSummary,
} from '@shared/agent-host'
import { harnessOf, isAgentId, isFullAccessMode, type AgentId } from '@shared/agents'
import { PortRequestError } from '@shared/port-rpc'
import type { SessionSnapshot, SessionStatus, SessionView } from '@shared/thread'
import {
  buildCrossHostContextPreview,
  buildCrossHostDispatchParams,
  buildCrossHostSection,
  defaultLocalHostName,
  inspectCrossHostTarget,
  MAX_CROSS_HOST_CONTEXT_CHARS,
  projectCrossHostTargets,
  type CachedCrossHostTargetData,
  type CrossHostRemoteHub,
  type HandoffCrossHostOptions,
  type WireCrossHostAgent,
  type WireCrossHostDelegateResult,
  type WireCrossHostProject,
  type WireCrossHostSection,
  type WireCrossHostTarget,
  type WireCrossHostTargetDataResult,
} from './live-handoff-cross-host'
import type { ServiceContext } from './live-services'
import { userSession } from './live-sessions'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export type {
  CrossHostRemoteHub,
  HandoffCrossHostOptions,
  WireCrossHostAgent,
  WireCrossHostDelegateResult,
  WireCrossHostProject,
  WireCrossHostSection,
  WireCrossHostTarget,
  WireCrossHostTargetDataResult,
}

const MAX_U32 = 0xffff_ffff
const MAX_HANDOFF_TEXT_CHARS = 64 * 1024
const MAX_BRANCH_NODES = 200
const MAX_BRANCH_PREVIEW_CHARS = 200
const MAX_BRANCH_LABEL_CHARS = 80
const MAX_NAME_CHARS = 120
const MAX_PATH_CHARS = 1024

const INSPECT_KEYS = new Set(['action'])
const BRANCHES_KEYS = new Set(['action'])
const SWITCH_AGENT_KEYS = new Set([
  'action',
  'version',
  'agentId',
  'text',
  'summarize',
  'confirmed',
])
const DELEGATE_KEYS = new Set(['action', 'version', 'agentId', 'text', 'confirmed'])
const SWITCH_BRANCH_KEYS = new Set(['action', 'version', 'branchId', 'confirmed'])
const CROSS_HOST_TARGET_KEYS = new Set(['action', 'hostId'])
const CROSS_HOST_DELEGATE_KEYS = new Set([
  'action',
  'version',
  'targetHostId',
  'targetProjectPath',
  'targetAgentId',
  'taskText',
  'includeContext',
  'contextText',
  'mode',
  'worktree',
  'confirmed',
])

export type HandoffAgentState = 'available' | 'unchecked' | 'auth_required' | 'unavailable'
export type HandoffIdleReason =
  'starting' | 'running' | 'awaiting_permission' | 'archived' | 'queued'
export type SwitchUnavailableReason = 'busy' | 'archived' | 'subagent' | 'rewound' | 'no_targets'
export type BranchUnavailableReason =
  'unsupported' | 'subagent' | 'archived' | 'running' | 'starting' | 'rewound' | 'empty' | 'failed'

export interface WireHandoffSession {
  title: string | null
  agentId: string
  agentName: string
  status: SessionStatus
  idle: boolean
  idleReason: HandoffIdleReason | null
  child: boolean
  hasBackgroundWork: boolean
  rewound: boolean
}

export interface WireSwitchTarget {
  id: string
  name: string
  harnessName: string
  state: HandoffAgentState
  isCurrent: boolean
}

export interface WireDelegateTarget {
  id: string
  name: string
  harnessName: string
  isCurrent: boolean
  status: DelegateAgentStatus
  inheritedModeName: string | null
  inheritedModeFullAccess: boolean
}

export interface WireBranchNode {
  id: string
  label: string | null
  preview: string
  previewRole: 'user' | 'assistant' | 'summary' | 'system'
  timestamp: number | null
  turnCount: number
  depth: number
  isLeaf: boolean
  isCurrent: boolean
  onActivePath: boolean
}

export interface WireHandoffSnapshot {
  action: 'inspect'
  version: number
  session: WireHandoffSession
  switchAgent: {
    canSwitch: boolean
    reason: SwitchUnavailableReason | null
    targets: WireSwitchTarget[]
  }
  delegate: {
    canDelegate: boolean
    reason: DelegateUnavailableReason | 'busy' | 'rewound' | 'unsupported' | 'failed' | null
    error?: SafeErrorCode
    targets: WireDelegateTarget[]
  }
  branches: {
    supported: boolean
    reason: BranchUnavailableReason | null
    error?: SafeErrorCode
    activeLeafId: string | null
    branchCount: number
    hasBranches: boolean
    nodes: WireBranchNode[]
  }
  crossHost: WireCrossHostSection
}

export interface WireBranchesResult {
  action: 'branches'
  version: number
  branches: WireHandoffSnapshot['branches']
}

export interface WireSwitchAgentResult {
  action: 'switchAgent'
  agentId: string
  agentName: string
}

export interface WireDelegateResult {
  action: 'delegate'
  agentId: string
  agentName: string
  childTitle: string | null
  session?: ReturnType<ServiceContext['sessionDirectory']['track']>
  directorySyncFailed?: true
}

export interface WireSwitchBranchResult {
  action: 'switchBranch'
  version: number
  branchId: string
  branches: WireHandoffSnapshot['branches']
}

export type WireHandoffResult =
  | WireHandoffSnapshot
  | WireBranchesResult
  | WireSwitchAgentResult
  | WireDelegateResult
  | WireSwitchBranchResult
  | WireCrossHostTargetDataResult
  | WireCrossHostDelegateResult

type ParsedRequest =
  | { action: 'inspect' }
  | { action: 'branches' }
  | { action: 'switchAgent'; version: number; agentId: string; text: string; summarize: boolean }
  | { action: 'delegate'; version: number; agentId: string; text: string }
  | { action: 'switchBranch'; version: number; branchId: string }
  | { action: 'crossHostTarget'; hostId: string }
  | {
      action: 'crossHostDelegate'
      version: number
      targetHostId: string
      targetProjectPath: string | null
      targetAgentId: string
      taskText: string
      includeContext: boolean
      contextText: string
      mode: 'default' | 'full-access'
      worktree: boolean
    }

interface CachedSnapshot {
  rowId: number
  sessionId: string
  version: number
  currentAgentId: AgentId
  switchTargets: Map<AgentId, { name: string; selectable: boolean }>
  delegateTargets: Map<AgentId, { name: string; ready: boolean }>
  branchTargets: Map<string, { isCurrent: boolean }>
  supportsBranches: boolean
  crossHostTargets: Map<string, WireCrossHostTarget>
}

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  conflict: 'conflict',
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isPortRequestErrorLike(error: unknown): error is { code: string } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function isPreviewErrorLike(error: unknown): error is { code: SafeErrorCode } {
  if (error instanceof PreviewError) return true
  return (
    error instanceof Error &&
    error.name === 'PreviewError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function mapHostError(error: unknown, fallback: SafeErrorCode): SafeErrorCode {
  if (isPreviewErrorLike(error)) return error.code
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

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseToken(token: number): number {
  if (typeof token !== 'number' || !Number.isSafeInteger(token) || token < 1 || token > MAX_U32) {
    throw new PreviewError('invalid_token')
  }
  return token
}

function parseVersion(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1 || value > MAX_U32) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseText(value: unknown): string {
  if (typeof value !== 'string') throw new PreviewError('missing_text')
  if (value.trim().length === 0) throw new PreviewError('empty_text')
  if (value.length > MAX_HANDOFF_TEXT_CHARS) throw new PreviewError('text_too_long')
  if (/[\0\ud800-\udfff]/u.test(value)) throw new PreviewError('invalid_request')
  return value
}

function parseOpaqueId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > 256 ||
    value.trim().length === 0 ||
    /\p{Cc}/u.test(value) ||
    /[\ud800-\udfff]/u.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function isDisallowedDisplayControl(code: number): boolean {
  return (code <= 0x1f && code !== 0x09 && code !== 0x0a && code !== 0x0d) || code === 0x7f
}

function sanitizeDisplay(value: string, maxChars: number): string {
  let out = ''
  let chunkStart = 0
  for (let i = 0; i < value.length; i += 1) {
    if (isDisallowedDisplayControl(value.charCodeAt(i))) {
      out += value.slice(chunkStart, i) + ' '
      chunkStart = i + 1
    }
  }
  const cleaned = (chunkStart === 0 ? value : out + value.slice(chunkStart)).trim()
  if (cleaned.length <= maxChars) return cleaned
  return cleaned.slice(0, maxChars - 1).trimEnd() + '…'
}

function sanitizeNullableDisplay(value: unknown, maxChars: number): string | null {
  if (typeof value !== 'string') return null
  const cleaned = sanitizeDisplay(value, maxChars)
  return cleaned.length > 0 ? cleaned : null
}

function parseOptionalPath(value: unknown): string | null {
  if (value === null || value === undefined) return null
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_PATH_CHARS ||
    value.trim().length === 0 ||
    /\p{Cc}/u.test(value) ||
    /[\ud800-\udfff]/u.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseContextText(value: unknown): string {
  if (value === undefined || value === null) return ''
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  if (value.length > MAX_CROSS_HOST_CONTEXT_CHARS) throw new PreviewError('text_too_long')
  if (/[\0\ud800-\udfff]/u.test(value)) throw new PreviewError('invalid_request')
  return value
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  switch (action) {
    case 'inspect':
      checkAllowedKeys(data, INSPECT_KEYS)
      return { action: 'inspect' }
    case 'branches':
      checkAllowedKeys(data, BRANCHES_KEYS)
      return { action: 'branches' }
    case 'switchAgent': {
      checkAllowedKeys(data, SWITCH_AGENT_KEYS)
      if (data.confirmed !== true) throw new PreviewError('operation_restricted')
      const version = parseVersion(data.version)
      const agentId = parseOpaqueId(data.agentId)
      const text = parseText(data.text)
      if (data.summarize !== undefined && typeof data.summarize !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'switchAgent',
        version,
        agentId,
        text,
        summarize: data.summarize === true,
      }
    }
    case 'delegate': {
      checkAllowedKeys(data, DELEGATE_KEYS)
      if (data.confirmed !== true) throw new PreviewError('operation_restricted')
      const version = parseVersion(data.version)
      const agentId = parseOpaqueId(data.agentId)
      const text = parseText(data.text)
      return { action: 'delegate', version, agentId, text }
    }
    case 'switchBranch': {
      checkAllowedKeys(data, SWITCH_BRANCH_KEYS)
      if (data.confirmed !== true) throw new PreviewError('operation_restricted')
      const version = parseVersion(data.version)
      const branchId = parseOpaqueId(data.branchId)
      return { action: 'switchBranch', version, branchId }
    }
    case 'crossHostTarget': {
      checkAllowedKeys(data, CROSS_HOST_TARGET_KEYS)
      const hostId = parseOpaqueId(data.hostId)
      return { action: 'crossHostTarget', hostId }
    }
    case 'crossHostDelegate': {
      checkAllowedKeys(data, CROSS_HOST_DELEGATE_KEYS)
      if (data.confirmed !== true) throw new PreviewError('operation_restricted')
      const version = parseVersion(data.version)
      const targetHostId = parseOpaqueId(data.targetHostId)
      const targetProjectPath = parseOptionalPath(data.targetProjectPath)
      const targetAgentId = parseOpaqueId(data.targetAgentId)
      const taskText = parseText(data.taskText)
      if (data.includeContext !== undefined && typeof data.includeContext !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      const includeContext = data.includeContext === true
      const contextText = parseContextText(data.contextText)
      let mode: 'default' | 'full-access' = 'default'
      if (data.mode !== undefined) {
        if (data.mode !== 'default' && data.mode !== 'full-access') {
          throw new PreviewError('invalid_request')
        }
        mode = data.mode
      }
      if (data.worktree !== undefined && typeof data.worktree !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'crossHostDelegate',
        version,
        targetHostId,
        targetProjectPath,
        targetAgentId,
        taskText,
        includeContext,
        contextText,
        mode,
        worktree: data.worktree === true && targetProjectPath !== null,
      }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function switchAgentState(status: AgentStatus): HandoffAgentState | null {
  if (status.hidden || status.disabled || status.uninstalled) return null
  if (!isAgentId(status.id) || harnessOf(status.id) === 'fake-agent') return null
  if (status.state === 'not-installed' || (status.package && !status.package.installed)) return null
  if (status.signIn === 'required' || status.credentialExpired) return 'auth_required'
  if (status.cli?.installed?.problem) return 'unavailable'
  if (status.state === 'ready') return 'available'
  if (status.state === 'available') {
    return status.signIn === 'signed-in' ? 'available' : 'unchecked'
  }
  return 'unavailable'
}

function isSelectableSwitchState(state: HandoffAgentState): boolean {
  return state === 'available' || state === 'unchecked'
}

function detectIdleReason(
  summary: SessionSummary,
  view: SessionView | undefined,
): HandoffIdleReason | null {
  if (summary.archivedAt != null) return 'archived'
  const status = view?.status ?? summary.status
  if (status === 'starting') return 'starting'
  if (status === 'awaiting_permission' || summary.permissionCount > 0) return 'awaiting_permission'
  if (status === 'running') return 'running'
  if (view && Array.isArray(view.queue) && view.queue.length > 0) return 'queued'
  return null
}

function isRewoundSession(view: SessionView | undefined): boolean {
  return view?.rewound != null
}

function detectBranchBlockReason(
  summary: SessionSummary,
  view: SessionView | undefined,
  archived = false,
): 'archived' | 'rewound' | 'starting' | 'running' | null {
  if (archived || summary.archivedAt != null) return 'archived'
  if (isRewoundSession(view)) return 'rewound'
  const status = view?.status ?? summary.status
  if (status === 'starting') return 'starting'
  const waitingBackground =
    status === 'running' &&
    (view ? view.waitingBackground === true : summary.phase === 'waiting_background')
  if (
    (status === 'running' && !waitingBackground) ||
    status === 'awaiting_permission' ||
    summary.permissionCount > 0 ||
    (view && Array.isArray(view.queue) && view.queue.length > 0)
  ) {
    return 'running'
  }
  return null
}

function isValidDelegatedSummary(
  created: SessionSummary,
  parent: SessionSummary,
  expectedAgentId: AgentId,
): boolean {
  if (!isRecord(created) || !userSession(created)) return false
  const attentionValid =
    created.attention === undefined ||
    created.attention === 'none' ||
    created.attention === 'permission' ||
    created.attention === 'unread' ||
    created.attention === 'error'
  return (
    typeof created.projectPath === 'string' &&
    created.projectPath.length > 0 &&
    typeof created.createdAt === 'number' &&
    Number.isSafeInteger(created.createdAt) &&
    created.createdAt >= 0 &&
    typeof created.updatedAt === 'number' &&
    Number.isSafeInteger(created.updatedAt) &&
    created.updatedAt >= 0 &&
    created.pinnedAt === null &&
    created.archivedAt === null &&
    (created.title === null || typeof created.title === 'string') &&
    attentionValid &&
    created.id !== parent.id &&
    created.parentId === parent.id &&
    created.agentId === expectedAgentId &&
    Boolean(created.scratch) === Boolean(parent.scratch) &&
    created.projectPath === parent.projectPath
  )
}

function projectBranchNodes(result: SessionBranchesResult): {
  activeLeafId: string | null
  branchCount: number
  hasBranches: boolean
  nodes: WireBranchNode[]
} {
  const validRole = (role: unknown): WireBranchNode['previewRole'] =>
    role === 'user' || role === 'assistant' || role === 'summary' || role === 'system'
      ? role
      : 'user'

  const rawNodes = Array.isArray(result.nodes) ? result.nodes.slice(0, MAX_BRANCH_NODES) : []
  const nodes: WireBranchNode[] = []
  for (const node of rawNodes as SessionBranchNode[]) {
    if (!isRecord(node)) continue
    let id: string
    try {
      id = parseOpaqueId(node.id)
    } catch {
      continue
    }
    const turnCount =
      typeof node.turnCount === 'number' &&
      Number.isSafeInteger(node.turnCount) &&
      node.turnCount >= 0
        ? node.turnCount
        : 0
    const depth =
      typeof node.depth === 'number' && Number.isSafeInteger(node.depth) && node.depth >= 0
        ? Math.min(node.depth, 16)
        : 0
    const timestamp =
      typeof node.timestamp === 'number' &&
      Number.isSafeInteger(node.timestamp) &&
      node.timestamp >= 0
        ? node.timestamp
        : null
    nodes.push({
      id,
      label: sanitizeNullableDisplay(node.label, MAX_BRANCH_LABEL_CHARS),
      preview:
        typeof node.preview === 'string'
          ? sanitizeDisplay(node.preview, MAX_BRANCH_PREVIEW_CHARS)
          : '',
      previewRole: validRole(node.previewRole),
      timestamp,
      turnCount,
      depth,
      isLeaf: node.isLeaf === true,
      isCurrent: node.isCurrent === true,
      onActivePath: node.onActivePath === true,
    })
  }
  const activeLeafId =
    typeof result.activeLeafId === 'string' && result.activeLeafId.trim().length > 0
      ? result.activeLeafId
      : null
  const branchCount =
    typeof result.branchCount === 'number' &&
    Number.isSafeInteger(result.branchCount) &&
    result.branchCount >= 0
      ? result.branchCount
      : nodes.filter((node) => node.isLeaf).length
  const hasBranches = result.hasBranches === true || branchCount > 1
  return { activeLeafId, branchCount, hasBranches, nodes }
}

function projectDelegateTargets(agents: readonly DelegateTargetAgent[]): WireDelegateTarget[] {
  const projected: WireDelegateTarget[] = []
  for (const agent of agents) {
    if (!isRecord(agent) || !isAgentId(agent.id) || harnessOf(agent.id) === 'fake-agent') continue
    const status: DelegateAgentStatus =
      agent.status === 'ready' ||
      agent.status === 'needs_sign_in' ||
      agent.status === 'installing' ||
      agent.status === 'failed'
        ? agent.status
        : 'failed'
    const inheritedMode =
      isRecord(agent.inheritedMode) &&
      typeof agent.inheritedMode.id === 'string' &&
      typeof agent.inheritedMode.name === 'string'
        ? {
            name: sanitizeDisplay(agent.inheritedMode.name, MAX_NAME_CHARS),
            fullAccess: isFullAccessMode(agent.inheritedMode.id, agent.id),
          }
        : null
    projected.push({
      id: agent.id,
      name: sanitizeDisplay(typeof agent.name === 'string' ? agent.name : agent.id, MAX_NAME_CHARS),
      harnessName: sanitizeDisplay(
        typeof agent.harnessName === 'string' ? agent.harnessName : harnessOf(agent.id),
        MAX_NAME_CHARS,
      ),
      isCurrent: agent.isCurrent === true,
      status,
      inheritedModeName: inheritedMode?.name ?? null,
      inheritedModeFullAccess: inheritedMode?.fullAccess ?? false,
    })
  }
  return projected
}

export class HandoffService {
  private readonly snapshots = new Map<number, CachedSnapshot>()
  private readonly crossHostTargetCache = new Map<string, CachedCrossHostTargetData>()
  private readonly inFlight = new Set<string>()
  private readonly unsubRemoteHub?: () => void
  private nextVersion = 0
  private closed = false

  constructor(
    private readonly context: ServiceContext,
    private readonly crossHost?: HandoffCrossHostOptions,
  ) {
    const hub = crossHost?.remoteHub
    if (hub?.on) {
      this.unsubRemoteHub = hub.on((event) => {
        if (this.closed) return
        if (event.type === 'changed' || event.type === 'closed' || event.type === 'resync') {
          this.crossHostTargetCache.clear()
          for (const rowId of [...this.snapshots.keys()]) {
            this.snapshots.delete(rowId)
            this.context.emit(rowId, { event: 'changed' })
          }
        }
      })
    }
  }

  private bumpVersion(): number {
    this.nextVersion = this.nextVersion >= MAX_U32 ? 1 : this.nextVersion + 1
    return this.nextVersion
  }

  private currentAccountId(): string | null {
    try {
      const id = this.crossHost?.accountId?.()
      return typeof id === 'string' && id.trim().length > 0 ? id.trim() : null
    } catch {
      return null
    }
  }

  private crossHostCacheKey(rowId: number, hostId: string): string {
    return `${rowId}:${hostId}`
  }

  private resolveBoundSession(
    rowId: number,
    options?: { allowArchived?: boolean },
  ): { sessionId: string; view: SessionView | undefined; archived: boolean } {
    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    const dirSummary = this.context.sessionDirectory.get(sessionId)
    const archived = dirSummary?.archivedAt != null
    if (archived && !options?.allowArchived) {
      throw new PreviewError('session_closed')
    }
    const view = this.context.recoverySession?.(rowId)
    if (view && view.id !== sessionId) {
      throw new PreviewError('conflict')
    }
    return { sessionId, view, archived }
  }

  private async fetchLiveSessionSummary(
    sessionId: string,
    options?: { allowArchived?: boolean },
  ): Promise<SessionSummary> {
    const listed = await this.context.port.request(
      'sessions.list',
      options?.allowArchived ? {} : { excludeArchived: true },
    )
    if (!Array.isArray(listed)) throw new PreviewError('request_failed')
    const found = listed.find((item) => item.id === sessionId)
    if (!found) throw new PreviewError('not_found')
    if (found.archivedAt != null && !options?.allowArchived)
      throw new PreviewError('session_closed')
    if (!userSession(found)) throw new PreviewError('operation_restricted')
    return found
  }

  private async hasBackgroundWork(sessionId: string, summary: SessionSummary): Promise<boolean> {
    if (summary.stillRunning != null) return true
    try {
      const work = await this.context.port.request('sessions.runningWork', {
        sessionIds: [sessionId],
      })
      return (
        isRecord(work) &&
        Array.isArray(work.sessions) &&
        work.sessions.some((item) => isRecord(item) && item.sessionId === sessionId)
      )
    } catch {
      return false
    }
  }

  private async inspect(rowId: number): Promise<WireHandoffSnapshot> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    const [summary, agentStatuses] = await Promise.all([
      this.fetchLiveSessionSummary(sessionId),
      this.context.port.request('agents.list', undefined),
    ])
    if (!Array.isArray(agentStatuses)) throw new PreviewError('request_failed')

    const background = await this.hasBackgroundWork(sessionId, summary)
    const idleReason = detectIdleReason(summary, view)
    const idle = idleReason === null
    const rewound = isRewoundSession(view)
    const currentAgent = agentStatuses.find((item) => item.id === summary.agentId)
    const currentAgentName = sanitizeDisplay(currentAgent?.name ?? summary.agentId, MAX_NAME_CHARS)

    // 1. Project local switch-agent targets (excluding current agent, keeping visible agents).
    const switchTargets: WireSwitchTarget[] = []
    const switchLookup = new Map<AgentId, { name: string; selectable: boolean }>()
    for (const status of agentStatuses) {
      const state = switchAgentState(status)
      if (!state) continue
      const isCurrent = status.id === summary.agentId
      if (isCurrent) continue
      const name = sanitizeDisplay(status.name, MAX_NAME_CHARS)
      const harnessName = sanitizeDisplay(status.harnessName, MAX_NAME_CHARS)
      switchTargets.push({
        id: status.id,
        name,
        harnessName,
        state,
        isCurrent: false,
      })
      switchLookup.set(status.id, { name, selectable: isSelectableSwitchState(state) })
    }

    const selectableSwitchCount = switchTargets.filter((target) =>
      isSelectableSwitchState(target.state),
    ).length
    let switchReason: SwitchUnavailableReason | null = null
    if (summary.archivedAt != null) {
      switchReason = 'archived'
    } else if (summary.origin === 'subagent') {
      switchReason = 'subagent'
    } else if (rewound) {
      switchReason = 'rewound'
    } else if (!idle) {
      switchReason = 'busy'
    } else if (selectableSwitchCount === 0) {
      switchReason = 'no_targets'
    }

    // 2. Fetch real delegation eligibility & #2727 inherited modes from the host.
    let delegateSection: WireHandoffSnapshot['delegate']
    const delegateLookup = new Map<AgentId, { name: string; ready: boolean }>()
    try {
      const result: DelegateAgentsResult = await this.context.port.request(
        'sessions.delegateAgents',
        { sessionId },
      )
      if (!isRecord(result) || typeof result.canDelegate !== 'boolean') {
        throw new PreviewError('request_failed')
      }
      if (!result.canDelegate) {
        delegateSection = {
          canDelegate: false,
          reason: result.reason ?? 'unsupported',
          targets: [],
        }
      } else {
        const targets = projectDelegateTargets(Array.isArray(result.agents) ? result.agents : [])
        for (const target of targets) {
          if (isAgentId(target.id)) {
            delegateLookup.set(target.id, {
              name: target.name,
              ready: target.status === 'ready',
            })
          }
        }
        delegateSection = {
          canDelegate: idle && !rewound && targets.some((target) => target.status === 'ready'),
          reason: rewound ? 'rewound' : !idle ? 'busy' : null,
          targets,
        }
      }
    } catch (error: unknown) {
      const code = mapHostError(error, 'request_failed')
      delegateSection = {
        canDelegate: false,
        reason: code === 'operation_restricted' ? 'unsupported' : 'failed',
        error: code,
        targets: [],
      }
    }

    // 3. Fetch native branches only when the session's harness advertises `capabilities.branches`.
    const supportsBranches =
      currentAgent?.capabilities?.branches === true && summary.origin !== 'subagent'
    let branchesSection: WireHandoffSnapshot['branches']
    const branchLookup = new Map<string, { isCurrent: boolean }>()
    if (summary.origin === 'subagent') {
      branchesSection = {
        supported: false,
        reason: 'subagent',
        activeLeafId: null,
        branchCount: 0,
        hasBranches: false,
        nodes: [],
      }
    } else if (!supportsBranches) {
      branchesSection = {
        supported: false,
        reason: 'unsupported',
        activeLeafId: null,
        branchCount: 0,
        hasBranches: false,
        nodes: [],
      }
    } else {
      try {
        const rawBranches = await this.context.port.request('sessions.branches', { sessionId })
        const projected = projectBranchNodes(rawBranches)
        for (const node of projected.nodes) {
          branchLookup.set(node.id, { isCurrent: node.isCurrent })
        }
        const branchBlock = detectBranchBlockReason(summary, view)
        let reason: BranchUnavailableReason | null = branchBlock
        if (reason === null && projected.nodes.length === 0) reason = 'empty'

        branchesSection = {
          supported: true,
          reason,
          ...projected,
        }
      } catch (error: unknown) {
        const code = mapHostError(error, 'request_failed')
        branchesSection = {
          supported: code !== 'operation_restricted',
          reason: code === 'operation_restricted' ? 'unsupported' : 'failed',
          error: code,
          activeLeafId: null,
          branchCount: 0,
          hasBranches: false,
          nodes: [],
        }
      }
    }

    // 4. Cross-host paired computers and optional editable origin context preview.
    const accountId = this.currentAccountId()
    const remoteHub = this.crossHost?.remoteHub
    const candidateHosts = remoteHub
      ? projectCrossHostTargets(remoteHub.knownHosts(), accountId)
      : []
    let contextPreview = ''
    if (candidateHosts.length > 0 && summary.archivedAt == null && summary.origin !== 'subagent') {
      let threadSnapshot: SessionSnapshot | null
      try {
        threadSnapshot = await this.context.port.request('sessions.snapshot', { sessionId })
      } catch {
        threadSnapshot = null
      }
      const projectName = summary.scratch
        ? null
        : summary.projectPath
            .replace(/[\\/]+$/, '')
            .split(/[\\/]/)
            .pop() || null
      contextPreview = buildCrossHostContextPreview(threadSnapshot, {
        sessionTitle: summary.title?.trim() || 'Session',
        projectName,
      })
    }
    const crossHostSection = buildCrossHostSection({
      summary,
      rewound,
      remoteHub,
      currentAccountId: accountId,
      contextPreview,
    })
    const crossHostLookup = new Map<string, WireCrossHostTarget>()
    for (const host of crossHostSection.hosts) {
      crossHostLookup.set(host.hostId, host)
    }

    const version = this.bumpVersion()
    this.snapshots.set(rowId, {
      rowId,
      sessionId,
      version,
      currentAgentId: summary.agentId,
      switchTargets: switchLookup,
      delegateTargets: delegateLookup,
      branchTargets: branchLookup,
      supportsBranches,
      crossHostTargets: crossHostLookup,
    })

    return {
      action: 'inspect',
      version,
      session: {
        title: sanitizeNullableDisplay(summary.title, MAX_NAME_CHARS),
        agentId: summary.agentId,
        agentName: currentAgentName,
        status: view?.status ?? summary.status,
        idle,
        idleReason,
        child: summary.parentId != null,
        hasBackgroundWork: background,
        rewound,
      },
      switchAgent: {
        canSwitch: switchReason === null,
        reason: switchReason,
        targets: switchTargets,
      },
      delegate: delegateSection,
      branches: branchesSection,
      crossHost: crossHostSection,
    }
  }

  /**
   * Lightweight branch tree fetch for the inline top-of-conversation Branch Navigator.
   * Works even when the session is running, rewound, or archived (reporting the exact
   * block reason while still letting the user inspect the branch tree).
   */
  private async inspectBranches(rowId: number): Promise<WireBranchesResult> {
    const { sessionId, view, archived } = this.resolveBoundSession(rowId, { allowArchived: true })
    const [summary, agentStatuses] = await Promise.all([
      this.fetchLiveSessionSummary(sessionId, { allowArchived: true }),
      this.context.port.request('agents.list', undefined),
    ])
    if (!Array.isArray(agentStatuses)) throw new PreviewError('request_failed')

    const currentAgent = agentStatuses.find((item) => item.id === summary.agentId)
    const supportsBranches =
      currentAgent?.capabilities?.branches === true && summary.origin !== 'subagent'

    let branchesSection: WireHandoffSnapshot['branches']
    const branchLookup = new Map<string, { isCurrent: boolean }>()

    if (summary.origin === 'subagent') {
      branchesSection = {
        supported: false,
        reason: 'subagent',
        activeLeafId: null,
        branchCount: 0,
        hasBranches: false,
        nodes: [],
      }
    } else if (!supportsBranches) {
      branchesSection = {
        supported: false,
        reason: 'unsupported',
        activeLeafId: null,
        branchCount: 0,
        hasBranches: false,
        nodes: [],
      }
    } else {
      try {
        const rawBranches = await this.context.port.request('sessions.branches', { sessionId })
        const projected = projectBranchNodes(rawBranches)
        for (const node of projected.nodes) {
          branchLookup.set(node.id, { isCurrent: node.isCurrent })
        }
        const branchBlock = detectBranchBlockReason(summary, view, archived)
        let reason: BranchUnavailableReason | null = branchBlock
        if (reason === null && projected.nodes.length === 0) reason = 'empty'

        branchesSection = {
          supported: true,
          reason,
          ...projected,
        }
      } catch (error: unknown) {
        const code = mapHostError(error, 'request_failed')
        branchesSection = {
          supported: code !== 'operation_restricted',
          reason: code === 'operation_restricted' ? 'unsupported' : 'failed',
          error: code,
          activeLeafId: null,
          branchCount: 0,
          hasBranches: false,
          nodes: [],
        }
      }
    }

    const existing = this.snapshots.get(rowId)
    const version = this.bumpVersion()
    this.snapshots.set(rowId, {
      rowId,
      sessionId,
      version,
      currentAgentId: summary.agentId,
      switchTargets:
        existing && existing.sessionId === sessionId ? existing.switchTargets : new Map(),
      delegateTargets:
        existing && existing.sessionId === sessionId ? existing.delegateTargets : new Map(),
      branchTargets: branchLookup,
      supportsBranches,
      crossHostTargets:
        existing && existing.sessionId === sessionId ? existing.crossHostTargets : new Map(),
    })

    return {
      action: 'branches',
      version,
      branches: branchesSection,
    }
  }

  private async runCrossHostTarget(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'crossHostTarget' }>,
  ): Promise<WireCrossHostTargetDataResult> {
    const { sessionId } = this.resolveBoundSession(rowId)
    const remoteHub = this.crossHost?.remoteHub
    if (!remoteHub) throw new PreviewError('operation_restricted')
    const summary = await this.fetchLiveSessionSummary(sessionId)
    const { wire, cached } = await inspectCrossHostTarget({
      remoteHub,
      hostId: req.hostId,
      originAgentId: summary.agentId,
      currentAccountId: this.currentAccountId(),
      timeoutMs: this.crossHost?.probeTimeoutMs,
      mapError: mapHostError,
    })
    this.crossHostTargetCache.set(this.crossHostCacheKey(rowId, req.hostId), cached)
    return wire
  }

  private async runCrossHostDelegate(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'crossHostDelegate' }>,
  ): Promise<WireCrossHostDelegateResult> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    const snapshot = this.requireSnapshot(rowId, sessionId, req.version)
    const remoteHub = this.crossHost?.remoteHub
    if (!remoteHub) throw new PreviewError('operation_restricted')
    if (!isAgentId(req.targetAgentId) || harnessOf(req.targetAgentId) === 'fake-agent') {
      throw new PreviewError('invalid_request')
    }

    const cachedHost = snapshot.crossHostTargets.get(req.targetHostId)
    if (!cachedHost || !cachedHost.selectable) {
      throw new PreviewError('operation_restricted')
    }
    const cachedTargetData = this.crossHostTargetCache.get(
      this.crossHostCacheKey(rowId, req.targetHostId),
    )
    if (!cachedTargetData) {
      throw new PreviewError('conflict')
    }
    const cachedAgent = cachedTargetData.agents.get(req.targetAgentId)
    if (!cachedAgent || !cachedAgent.selectable) {
      throw new PreviewError('operation_restricted')
    }
    let targetProjectName: string | null = null
    if (req.targetProjectPath !== null) {
      const cachedProject = cachedTargetData.projects.get(req.targetProjectPath)
      if (!cachedProject || cachedProject.missing) {
        throw new PreviewError('operation_restricted')
      }
      targetProjectName = cachedProject.name
    }

    if (this.inFlight.has(sessionId)) throw new PreviewError('session_busy')
    this.inFlight.add(sessionId)
    try {
      const summary = await this.fetchLiveSessionSummary(sessionId)
      if (summary.parentId != null || summary.origin === 'subagent') {
        throw new PreviewError('operation_restricted')
      }
      if (isRewoundSession(view)) throw new PreviewError('operation_restricted')

      // Re-verify the target host is still paired and online in RemoteHub before dispatching.
      const freshHosts = projectCrossHostTargets(remoteHub.knownHosts(), this.currentAccountId())
      const freshHost = freshHosts.find((item) => item.hostId === req.targetHostId)
      if (!freshHost) throw new PreviewError('not_found')
      if (!freshHost.selectable) throw new PreviewError('agent_unavailable')

      const originHostName = this.crossHost?.selfName?.() || defaultLocalHostName()
      const originSessionTitle = sanitizeNullableDisplay(summary.title, MAX_NAME_CHARS) ?? 'Session'
      const params = buildCrossHostDispatchParams({
        originSessionId: sessionId,
        originHostName,
        originSessionTitle,
        targetHost: freshHost,
        targetProjectPath: req.targetProjectPath,
        targetProjectName,
        targetAgentId: req.targetAgentId,
        targetAgentName: cachedAgent.name,
        taskText: req.taskText,
        includeContext: req.includeContext,
        contextText: req.contextText,
        mode: req.mode,
        worktree: req.worktree,
        language: this.context.locale(),
      })

      const dispatched = await this.context.port.request('sessions.dispatchRemote', params)
      // Invalidate snapshot version immediately after host accepted dispatch to prevent replay.
      this.snapshots.delete(rowId)
      if (
        !isRecord(dispatched) ||
        typeof dispatched.delegationId !== 'string' ||
        !dispatched.delegationId.trim() ||
        !isRecord(dispatched.summary) ||
        typeof dispatched.summary.id !== 'string' ||
        !dispatched.summary.id.trim()
      ) {
        throw new PreviewError('request_failed')
      }
      const targetTitle =
        sanitizeNullableDisplay(dispatched.summary.title, MAX_NAME_CHARS) ??
        sanitizeDisplay(req.taskText, MAX_NAME_CHARS)

      return {
        action: 'crossHostDelegate',
        delegationId: sanitizeDisplay(dispatched.delegationId, 128),
        targetHostId: freshHost.hostId,
        targetHostName: freshHost.name,
        targetSessionId: sanitizeDisplay(dispatched.summary.id, 128),
        targetProjectPath: req.targetProjectPath,
        targetProjectName,
        targetAgentId: req.targetAgentId,
        targetAgentName: cachedAgent.name,
        targetTitle,
      }
    } finally {
      this.inFlight.delete(sessionId)
    }
  }

  private requireSnapshot(rowId: number, sessionId: string, version: number): CachedSnapshot {
    const cached = this.snapshots.get(rowId)
    if (!cached || cached.sessionId !== sessionId || cached.version !== version) {
      throw new PreviewError('conflict')
    }
    return cached
  }

  private async runSwitchAgent(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'switchAgent' }>,
  ): Promise<WireSwitchAgentResult> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    const snapshot = this.requireSnapshot(rowId, sessionId, req.version)
    if (!isAgentId(req.agentId)) throw new PreviewError('invalid_request')
    const cachedTarget = snapshot.switchTargets.get(req.agentId)
    if (!cachedTarget || !cachedTarget.selectable || req.agentId === snapshot.currentAgentId) {
      throw new PreviewError('operation_restricted')
    }

    if (this.inFlight.has(sessionId)) throw new PreviewError('session_busy')
    this.inFlight.add(sessionId)
    try {
      // Fresh host-state re-verification before handing off.
      const [summary, agentStatuses] = await Promise.all([
        this.fetchLiveSessionSummary(sessionId),
        this.context.port.request('agents.list', undefined),
      ])
      if (summary.agentId !== snapshot.currentAgentId) throw new PreviewError('conflict')
      const idleReason = detectIdleReason(summary, view)
      if (idleReason !== null) {
        throw new PreviewError(idleReason === 'archived' ? 'session_closed' : 'session_busy')
      }
      if (isRewoundSession(view)) throw new PreviewError('operation_restricted')
      const freshTarget = agentStatuses.find((item) => item.id === req.agentId)
      const freshState = freshTarget ? switchAgentState(freshTarget) : null
      if (!freshTarget || !freshState) throw new PreviewError('agent_unavailable')
      if (freshState === 'auth_required') throw new PreviewError('auth_required')
      if (!isSelectableSwitchState(freshState)) throw new PreviewError('agent_unavailable')

      // Do not forward options, provider, or role so permissions and model routing stay unchanged.
      await this.context.port.request('sessions.switchAgent', {
        sessionId,
        agentId: req.agentId,
        content: [{ type: 'text', text: req.text }],
        ...(req.summarize ? { summarize: true } : {}),
        language: this.context.locale(),
      })
      this.snapshots.delete(rowId)
      return {
        action: 'switchAgent',
        agentId: req.agentId,
        agentName: sanitizeDisplay(freshTarget.name, MAX_NAME_CHARS),
      }
    } finally {
      this.inFlight.delete(sessionId)
    }
  }

  private async runDelegate(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'delegate' }>,
  ): Promise<WireDelegateResult> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    const snapshot = this.requireSnapshot(rowId, sessionId, req.version)
    if (!isAgentId(req.agentId)) throw new PreviewError('invalid_request')
    const cachedTarget = snapshot.delegateTargets.get(req.agentId)
    if (!cachedTarget || !cachedTarget.ready) {
      throw new PreviewError('operation_restricted')
    }

    if (this.inFlight.has(sessionId)) throw new PreviewError('session_busy')
    this.inFlight.add(sessionId)
    try {
      const parentDir = this.context.sessionDirectory.get(sessionId)
      if (parentDir?.child) throw new PreviewError('operation_restricted')
      const parentHandle = parentDir?.handle
      const [summary, freshDelegate] = await Promise.all([
        this.fetchLiveSessionSummary(sessionId),
        this.context.port.request('sessions.delegateAgents', { sessionId }),
      ])
      if (summary.parentId != null) throw new PreviewError('operation_restricted')
      if (
        parentDir &&
        (Boolean(summary.scratch) !== Boolean(parentDir.scratch) ||
          (summary.scratch ? '' : summary.projectPath) !== parentDir.projectPath)
      ) {
        throw new PreviewError('conflict')
      }
      const idleReason = detectIdleReason(summary, view)
      if (idleReason !== null) {
        throw new PreviewError(idleReason === 'archived' ? 'session_closed' : 'session_busy')
      }
      if (isRewoundSession(view)) throw new PreviewError('operation_restricted')
      if (!isRecord(freshDelegate) || !freshDelegate.canDelegate) {
        throw new PreviewError('operation_restricted')
      }
      const target = Array.isArray(freshDelegate.agents)
        ? freshDelegate.agents.find((item) => item.id === req.agentId)
        : undefined
      if (!target) throw new PreviewError('agent_unavailable')
      if (target.status === 'needs_sign_in') throw new PreviewError('auth_required')
      if (target.status === 'installing') throw new PreviewError('session_busy')
      if (target.status !== 'ready') throw new PreviewError('agent_unavailable')

      // Omit `mode` so the host enforces #2727 inherited permission ceiling unchanged.
      const created = await this.context.port.request('sessions.delegate', {
        sessionId,
        agentId: req.agentId,
        content: [{ type: 'text', text: req.text }],
        language: this.context.locale(),
      })
      // Invalidate snapshot immediately once delegation executed so the version cannot be replayed.
      this.snapshots.delete(rowId)
      if (
        !isValidDelegatedSummary(created, summary, req.agentId) ||
        this.context.sessionDirectory.get(created.id) !== undefined ||
        (parentHandle !== undefined &&
          this.context.sessionDirectory.get(sessionId)?.handle !== parentHandle)
      ) {
        throw new PreviewError('conflict')
      }
      let session: ReturnType<ServiceContext['sessionDirectory']['track']> | undefined
      try {
        const tracked = this.context.sessionDirectory.track(created)
        if (
          isRecord(tracked) &&
          typeof tracked.handle === 'string' &&
          tracked.handle.length > 0 &&
          tracked.child === true
        ) {
          session = tracked
        }
      } catch {
        session = undefined
      }
      if (!session) {
        return {
          action: 'delegate',
          agentId: req.agentId,
          agentName: sanitizeDisplay(target.name, MAX_NAME_CHARS),
          childTitle: sanitizeNullableDisplay(created.title, MAX_NAME_CHARS),
          directorySyncFailed: true,
        }
      }
      return {
        action: 'delegate',
        agentId: req.agentId,
        agentName: sanitizeDisplay(target.name, MAX_NAME_CHARS),
        childTitle: sanitizeNullableDisplay(created.title, MAX_NAME_CHARS),
        session,
      }
    } finally {
      this.inFlight.delete(sessionId)
    }
  }

  private async runSwitchBranch(
    rowId: number,
    req: Extract<ParsedRequest, { action: 'switchBranch' }>,
  ): Promise<WireSwitchBranchResult> {
    const { sessionId, view } = this.resolveBoundSession(rowId)
    const snapshot = this.requireSnapshot(rowId, sessionId, req.version)
    if (!snapshot.supportsBranches) throw new PreviewError('operation_restricted')
    const cachedBranch = snapshot.branchTargets.get(req.branchId)
    if (!cachedBranch) throw new PreviewError('not_found')
    if (cachedBranch.isCurrent) throw new PreviewError('conflict')

    if (this.inFlight.has(sessionId)) throw new PreviewError('session_busy')
    this.inFlight.add(sessionId)
    try {
      const [summary, freshBranches] = await Promise.all([
        this.fetchLiveSessionSummary(sessionId),
        this.context.port.request('sessions.branches', { sessionId }),
      ])
      const branchBlock = detectBranchBlockReason(summary, view)
      if (branchBlock === 'archived') throw new PreviewError('session_closed')
      if (branchBlock === 'rewound') throw new PreviewError('operation_restricted')
      if (branchBlock !== null) throw new PreviewError('session_busy')
      const beforeProjected = projectBranchNodes(freshBranches)
      const freshNode = beforeProjected.nodes.find((node) => node.id === req.branchId)
      if (!freshNode) throw new PreviewError('conflict')
      if (freshNode.isCurrent) throw new PreviewError('conflict')

      const updatedRaw = await this.context.port.request('sessions.switchBranch', {
        sessionId,
        branchId: req.branchId,
      })
      const projected = projectBranchNodes(updatedRaw)
      const nextBranches = new Map<string, { isCurrent: boolean }>()
      for (const node of projected.nodes) {
        nextBranches.set(node.id, { isCurrent: node.isCurrent })
      }
      const nextVersion = this.bumpVersion()
      this.snapshots.set(rowId, {
        ...snapshot,
        version: nextVersion,
        branchTargets: nextBranches,
      })
      return {
        action: 'switchBranch',
        version: nextVersion,
        branchId: req.branchId,
        branches: {
          supported: true,
          reason: projected.nodes.length === 0 ? 'empty' : null,
          ...projected,
        },
      }
    } finally {
      this.inFlight.delete(sessionId)
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<WireHandoffResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseToken(token)
    const req = parseRequest(data)

    try {
      switch (req.action) {
        case 'inspect':
          return await this.inspect(rowId)
        case 'branches':
          return await this.inspectBranches(rowId)
        case 'switchAgent':
          return await this.runSwitchAgent(rowId, req)
        case 'delegate':
          return await this.runDelegate(rowId, req)
        case 'switchBranch':
          return await this.runSwitchBranch(rowId, req)
        case 'crossHostTarget':
          return await this.runCrossHostTarget(rowId, req)
        case 'crossHostDelegate':
          return await this.runCrossHostDelegate(rowId, req)
      }
    } catch (error: unknown) {
      throw new PreviewError(mapHostError(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (this.closed || this.snapshots.size === 0) return
    if (event.type === 'session.summary' || event.type === 'session.removed') {
      const targetId = event.type === 'session.summary' ? event.summary.id : event.sessionId
      for (const [rowId, snap] of [...this.snapshots.entries()]) {
        if (snap.sessionId === targetId) {
          this.snapshots.delete(rowId)
          this.context.emit(rowId, { event: 'changed' })
        }
      }
    } else if (event.type === 'agent.status' || event.type === 'agent.removed') {
      for (const rowId of [...this.snapshots.keys()]) {
        this.snapshots.delete(rowId)
        this.context.emit(rowId, { event: 'changed' })
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.unsubRemoteHub?.()
    this.snapshots.clear()
    this.crossHostTargetCache.clear()
    this.inFlight.clear()
  }
}
