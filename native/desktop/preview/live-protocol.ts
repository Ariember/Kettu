// Only these operations cross the local desktop pipe. No generic host RPC.
import { Buffer } from 'node:buffer'
import { platform } from 'node:process'
import {
  hasActiveBackgroundWork,
  type AgentAccount,
  type Project,
  type SessionSummary,
} from '@shared/agent-host'
import { branchProblem } from '@shared/branch-name'
import type { WorktreeState } from '@shared/git'
import { MAX_WORKTREE_REPOSITORIES } from '../../../src/agent-host/storage'
import type { Platform } from '@shared/platform'
import { expiryOf, knownExpiry } from '@shared/prompt-cache'
import { isAbsolutePath } from '../../../src/agent-host/paths'
import type { LiveAgent } from './live-agents'
import { expandComputerMentions } from './live-host-mentions'
import type { SideRequest } from './side'
import {
  parseAttachments,
  parsePluginMentions,
  parseTerminalRefs,
  type LiveMessage,
} from './live-attachments'
import { sanitizeSessionPullRequests, type WireSessionPullRequest } from './live-git-pr'
import {
  parseAdapterObject,
  parseEntryId,
  parseSessionIndex,
  parseU32,
  PreviewError,
  type AdapterRequest,
  type AdapterResponse,
  type SafeErrorCode,
} from './protocol'

type SessionOp = 'cancel' | 'page' | 'choose' | 'unqueue' | 'sendnow' | 'resume'
export type PanelRequest =
  | SideRequest
  | Extract<AdapterRequest, { op: 'context' | 'threadmedia' }>
  | (Extract<AdapterRequest, { op: 'requests' }> & { older?: number; refresh?: number })

export const services = [
  'usage',
  'settings',
  'account',
  'files',
  'git',
  'terminal',
  'projects',
  'sessions',
  'insights',
  'computer',
  'search',
  'options',
  'inbox',
  'reminders',
  'artifacts',
  'attachments',
  'routines',
  'market',
  'bots',
  'workflows',
  'tasks',
  'roles',
  'memory',
  'migration',
  'providers',
  'access',
  'worktrees',
  'recovery',
  'review',
  'handoff',
  'turnundo',
  'sideagents',
  'admin',
  'commands',
  'rewind',
  'queueundo',
  'board',
  'linkpreview',
  'drafts',
  'hosts',
  'hosting',
  'tunnels',
  'remote',
  'rd',
  'ssh',
  'sharing',
  'providerBridge',
  'devices',
] as const
export type ServiceName = (typeof services)[number]

// Services owned strictly by the local desktop runtime (local settings, account, host
// connections, local hosting, remote desktop/SSH/sharing management, link preview, drafts).
// Every other service is backed by the connected host and authorized server-side.
export const DESKTOP_LOCAL_SERVICES: ReadonlySet<ServiceName> = new Set<ServiceName>([
  'settings',
  'account',
  'hosts',
  'hosting',
  'tunnels',
  'remote',
  'rd',
  'ssh',
  'sharing',
  'devices',
  'linkpreview',
  'drafts',
])

export const ALLOWED_REMOTE_SERVICES: ReadonlySet<ServiceName> = new Set<ServiceName>(
  services.filter((name) => !DESKTOP_LOCAL_SERVICES.has(name)),
)

export type ServiceRequest = {
  op: 'service'
  id: number
  service: ServiceName
  token: number
  data: unknown
}

export type CreateWorktree =
  | {
      base: string
      branch?: string
      repositories?: string[]
    }
  | {
      path: string
    }

export type LiveRequest =
  | ServiceRequest
  | PanelRequest
  | { op: 'visibility'; id: number; visible: boolean }
  | Extract<AdapterRequest, { op: SessionOp }>
  | (Extract<AdapterRequest, { op: 'prompt' }> & LiveMessage & { unarchive?: true })
  | (Extract<AdapterRequest, { op: 'queue' }> &
      LiveMessage & { unarchive?: true; quickReply?: true })
  | { op: 'addproject'; id: number; path: string }
  | {
      op: 'checkagent'
      id: number
      token: number
      project: string
      agent: string
      preview?: boolean
      accept?: number
      model?: string
    }
  | { op: 'open'; id: number; epoch: number; session: string }
  | { op: 'detach'; id: number; epoch: number }
  | { op: 'retry'; id: number; epoch: number }
  | (LiveMessage & {
      op: 'create'
      id: number
      epoch: number
      project: string
      agent: string
      model?: string
      mode?: string
      worktree?: CreateWorktree
    })

type LiveProject = Pick<Project, 'path' | 'name' | 'missing' | 'pinnedAt'> & {
  handle?: string
  git?: boolean
}
export type LiveWorktree = {
  branch: string
  path: string
  cwd?: string
  base: string
  state: WorktreeState
}

const LIVE_WORKTREE_STATES = new Set<WorktreeState>([
  'creating',
  'setup',
  'setup-failed',
  'ready',
  'missing',
  'removed',
  'gone',
])

function projectLiveWorktree(worktree: SessionSummary['worktree']): LiveWorktree | undefined {
  if (worktree == null) return undefined
  if (typeof worktree !== 'object' || Array.isArray(worktree)) {
    return { branch: '', path: '', base: '', state: 'missing' }
  }
  const branch = typeof worktree.branch === 'string' ? worktree.branch : ''
  const wtPath = typeof worktree.path === 'string' ? worktree.path : ''
  const base = typeof worktree.base === 'string' ? worktree.base : ''
  const state =
    typeof worktree.state === 'string' && LIVE_WORKTREE_STATES.has(worktree.state)
      ? worktree.state
      : ('missing' as const)
  const cwd =
    worktree.cwd === undefined ? undefined : typeof worktree.cwd === 'string' ? worktree.cwd : ''
  return {
    branch,
    path: wtPath,
    ...(cwd !== undefined && { cwd }),
    base,
    state,
  }
}

export type LiveSummaryCache =
  | { state: 'none' }
  | {
      state: 'known'
      lastRequestAt: number
      ttl: number
      expiresAt: number
      estimate: boolean
    }

type CacheProjectionInput = Pick<SessionSummary, 'agentId' | 'origin'> & {
  cache?: SessionSummary['cache']
  model?: SessionSummary['model']
}

export function projectLiveSummaryCache(
  session: CacheProjectionInput,
  accountKind: AgentAccount['kind'] | null = null,
): LiveSummaryCache | undefined {
  if (session.origin === 'subagent') return undefined
  if (session.cache === null) return { state: 'none' }
  if (!session.cache || typeof session.cache !== 'object') return undefined
  const { lastRequestAt, ttl } = session.cache
  if (
    typeof lastRequestAt !== 'number' ||
    !Number.isSafeInteger(lastRequestAt) ||
    lastRequestAt <= 0
  ) {
    return undefined
  }
  if (ttl !== null && (typeof ttl !== 'number' || !Number.isSafeInteger(ttl) || ttl <= 0)) {
    return undefined
  }
  const model = typeof session.model === 'string' && session.model.trim() ? session.model : null
  const account = accountKind === null ? null : { kind: accountKind, email: null, label: '' }
  const expiry = knownExpiry(expiryOf(session.agentId, { lastRequestAt, ttl }, model, account))
  if (
    !expiry ||
    !Number.isSafeInteger(expiry.ttl) ||
    expiry.ttl <= 0 ||
    !Number.isSafeInteger(expiry.expiresAt) ||
    expiry.expiresAt <= expiry.lastRequestAt
  ) {
    return undefined
  }
  return {
    state: 'known',
    lastRequestAt: expiry.lastRequestAt,
    ttl: expiry.ttl,
    expiresAt: expiry.expiresAt,
    estimate: expiry.estimate,
  }
}

export function sameLiveSummaryCache(
  a: LiveSummaryCache | undefined,
  b: LiveSummaryCache | undefined,
): boolean {
  if (a === b) return true
  if (!a || !b || a.state !== b.state) return false
  if (a.state === 'none' || b.state === 'none') return true
  return (
    a.lastRequestAt === b.lastRequestAt &&
    a.ttl === b.ttl &&
    a.expiresAt === b.expiresAt &&
    a.estimate === b.estimate
  )
}

export interface SubagentDigest {
  tools?: number
  durationMs?: number
  startedAt?: number
  cancelled?: true
  taskFailed?: true
  failed?: true
}

type LiveSummary = Pick<
  SessionSummary,
  | 'id'
  | 'agentId'
  | 'projectPath'
  | 'title'
  | 'status'
  | 'createdAt'
  | 'updatedAt'
  | 'permissionCount'
  | 'pinnedAt'
  | 'pinScope'
  | 'archivedAt'
> & {
  origin?: SessionSummary['origin']
  taskId?: string
  stepName?: string
  botId?: string
  botName?: string
  botVisibility?: 'bot_private' | 'project'
  routineId?: string
  child: boolean
  parentId?: string
  digest?: SubagentDigest
  background: boolean
  unread?: boolean
  scratch?: true
  handle?: string
  worktree?: LiveWorktree
  cache?: LiveSummaryCache
  prs?: WireSessionPullRequest[]
}

export const LIVE_BINARY_MAGIC = new Uint8Array([0x00, 0x4b, 0x42, 0x01])
export const LIVE_BINARY_HEADER_BYTES = 12
export const MAX_LIVE_BINARY_META_BYTES = 16 * 1024
export const MAX_LIVE_BINARY_PAYLOAD_BYTES = 4 * 1024 * 1024

export type LiveBinaryFrame = {
  v: 1
  op: 'binary'
  id: 0
  service: 'rd'
  token: 0
  data: unknown
  payload: Uint8Array
}

export type LiveResponse =
  | { v: 1; op: 'quiescent'; seen: number; resume: import('./live-sidecar').Resume }
  | { v: 1; op: 'showwindow' }
  | (Omit<ServiceRequest, 'data'> & { v: 1 } & ({ data: unknown } | { error: SafeErrorCode }))
  | LiveBinaryFrame
  | { v: 1; op: 'accepted'; id: number }
  | { v: 1; op: 'catalog'; projects: LiveProject[]; sessions: LiveSummary[] }
  | { v: 1; op: 'agents'; agents: LiveAgent[]; discovering?: true; defaultAgent?: string }
  | { v: 1; op: 'project'; id: number; project: LiveProject }
  | { v: 1; op: 'agent'; id: number; token: number; agent: LiveAgent }
  | { v: 1; op: 'created'; id: number; session: LiveSummary }
  | { v: 1; op: 'summary'; session: LiveSummary }
  | {
      v: 1
      op: 'failure'
      action: LiveRequest['op'] | 'snapshot'
      id: number
      error: SafeErrorCode
      token?: number
      epoch?: number
      entry?: string
    }
  | (Extract<
      AdapterResponse,
      { op: 'thread' | 'side' | 'sideack' | 'context' | 'requests' | 'threadmedia' }
    > & {
      epoch: number
    })
  | (Extract<AdapterResponse, { op: 'queued' }> & { entry?: string })
  | Extract<AdapterResponse, { op: 'error' | 'removed' }>

// Log redaction would rewrite source code and the preview's JS bridge. Only
// the original document on the exact local reply may cross the GPUI pipe
// verbatim. A shape or flag from the host cannot opt in.
const editorText = new WeakMap<object, string>()
const artifactHtml = new WeakMap<object, { field: string; text: string }>()

export function editorDocument<T extends { kind: 'text'; text: string }>(document: T): T {
  editorText.set(document, document.text)
  return document
}

export function artifactDocument<
  T extends
    | { action: 'openFrame' | 'prepareCapture'; document: string }
    | { action: 'openFrame'; staticHtml: string },
>(reply: T): T {
  artifactHtml.set(
    reply,
    'staticHtml' in reply
      ? { field: 'staticHtml', text: reply.staticHtml }
      : { field: 'document', text: reply.document },
  )
  return reply
}

function serviceReply(frame: LiveResponse): Partial<ServiceRequest> | null {
  if (frame.op !== 'service' || !('data' in frame)) return null
  if (frame.token > 0) return frame
  // Remote workspace windows wrap the same reply in a local service event.
  if (frame.service !== 'remote' || frame.token !== 0) return null
  const event = frame.data as { event?: unknown; frame?: Partial<ServiceRequest> } | null
  const inner = event?.frame
  return event?.event === 'frame' &&
    inner?.op === 'service' &&
    typeof inner.token === 'number' &&
    inner.token > 0
    ? inner
    : null
}

export function encodeLiveJsonFrame(
  frame: Exclude<LiveResponse, LiveBinaryFrame>,
  redact: (value: string) => string = (value) => value,
): Buffer {
  const reply = serviceReply(frame)
  const line =
    JSON.stringify(frame, function (key, value: unknown) {
      if (typeof value !== 'string') return value
      if (reply && this === reply.data) {
        if (reply.service === 'files' && key === 'text' && editorText.get(this) === value)
          return value
        if (reply.service === 'artifacts') {
          const html = artifactHtml.get(this)
          if (html?.field === key && html.text === value) return value
        }
      }
      return redact(value)
    }) + '\n'
  return Buffer.from(line, 'utf8')
}

export function encodeLiveBinaryFrame(
  frame: LiveBinaryFrame,
  redact: (value: string) => string = (value) => value,
): { prefix: Buffer; payload: Uint8Array } | null {
  if (
    frame.v !== 1 ||
    frame.op !== 'binary' ||
    frame.token !== 0 ||
    frame.service !== 'rd' ||
    frame.id !== 0 ||
    !(frame.payload instanceof Uint8Array) ||
    frame.payload.byteLength === 0 ||
    frame.payload.byteLength > MAX_LIVE_BINARY_PAYLOAD_BYTES
  ) {
    return null
  }
  let metaJson: string
  try {
    metaJson = JSON.stringify(
      {
        v: frame.v,
        op: frame.op,
        id: frame.id,
        service: frame.service,
        token: frame.token,
        data: frame.data,
      },
      (_key, value: unknown) => (typeof value === 'string' ? redact(value) : value),
    )
  } catch {
    return null
  }
  if (typeof metaJson !== 'string') return null
  const metaBytes = Buffer.from(metaJson, 'utf8')
  if (metaBytes.byteLength < 2 || metaBytes.byteLength > MAX_LIVE_BINARY_META_BYTES) {
    return null
  }
  const prefix = Buffer.allocUnsafe(LIVE_BINARY_HEADER_BYTES + metaBytes.byteLength)
  prefix.set(LIVE_BINARY_MAGIC, 0)
  prefix.writeUInt32BE(metaBytes.byteLength, 4)
  prefix.writeUInt32BE(frame.payload.byteLength, 8)
  metaBytes.copy(prefix, LIVE_BINARY_HEADER_BYTES)
  return { prefix, payload: frame.payload }
}

export function liveProject(
  project: Pick<Project, 'path' | 'name' | 'missing' | 'pinnedAt' | 'repositories'> & {
    handle?: string
    git?: boolean
  },
): LiveProject {
  const { path, name, missing, pinnedAt, handle } = project
  const git =
    project.git !== undefined
      ? project.git
      : project.repositories
        ? project.repositories.some((repo) => repo.git)
        : undefined
  return {
    path,
    name,
    missing,
    ...(pinnedAt !== undefined && { pinnedAt, handle }),
    ...(git !== undefined && { git }),
  }
}

export function liveSummary(
  session: SessionSummary,
  parentId?: string,
  accountKind: AgentAccount['kind'] | null = null,
): LiveSummary {
  const { id, agentId, projectPath, title, status, createdAt, updatedAt, permissionCount } = session
  const scratch = session.scratch === true
  const worktree = projectLiveWorktree(session.worktree)
  const cache = projectLiveSummaryCache(session, accountKind)
  const prs = sanitizeSessionPullRequests(session)
  return {
    id,
    agentId,
    projectPath: scratch ? '' : projectPath,
    title,
    status,
    createdAt,
    updatedAt,
    permissionCount,
    pinnedAt: session.pinnedAt,
    ...(session.pinScope === 'project' && { pinScope: session.pinScope }),
    archivedAt: session.archivedAt,
    ...(session.origin !== 'user' && { origin: session.origin }),
    ...(session.task && {
      taskId: session.task.taskId,
      stepName: session.task.stepName ?? session.task.stepPrefix ?? session.task.stepId,
    }),
    ...(session.bot && {
      botId: session.bot.botId,
      ...(session.bot.botName ? { botName: session.bot.botName } : {}),
      ...(session.bot.visibility === 'bot_private' || session.bot.visibility === 'project'
        ? { botVisibility: session.bot.visibility }
        : {}),
    }),
    ...(session.routine && { routineId: session.routine.routineId }),
    child: session.parentId != null,
    ...(parentId !== undefined && { parentId }),
    background: hasActiveBackgroundWork(session) || session.workPending === true,
    ...(session.attention != null && { unread: session.attention === 'unread' }),
    ...(scratch && { scratch: true as const }),
    ...(worktree !== undefined && { worktree }),
    ...(cache !== undefined && { cache }),
    ...(prs !== undefined && { prs }),
  }
}

function optionalProjectPath(value: unknown, hostPlatform: Platform = platform): string {
  return value === '' ? '' : projectPath(value, hostPlatform)
}

export function projectPath(value: unknown, hostPlatform: Platform = platform): string {
  if (
    typeof value !== 'string' ||
    value.length > 32_768 ||
    !isAbsolutePath(value, hostPlatform) ||
    /[\p{Cc}\ud800-\udfff]/u.test(value)
  )
    throw new PreviewError('invalid_path')
  return value
}

function identifier(value: unknown): string {
  const id = parseEntryId(value)
  if (!id || /[\ud800-\udfff]/u.test(id)) throw new PreviewError('invalid_request')
  return id
}

function numberKey(value: unknown): number {
  const key = parseU32(value)
  if (key === undefined) throw new PreviewError('invalid_token')
  return key
}

function parseCreateWorktree(value: unknown, hostPlatform: Platform = platform): CreateWorktree {
  if (typeof value !== 'object' || value === null || Array.isArray(value))
    throw new PreviewError('invalid_request')
  const raw = value as Record<string, unknown>
  if ('path' in raw) {
    if (Object.keys(raw).some((key) => key !== 'path')) throw new PreviewError('unexpected_field')
    const wtPath = raw.path
    if (
      typeof wtPath !== 'string' ||
      wtPath.length === 0 ||
      wtPath.length > 32_768 ||
      !isAbsolutePath(wtPath, hostPlatform) ||
      /[\p{Cc}\ud800-\udfff]/u.test(wtPath)
    )
      throw new PreviewError('invalid_request')
    return { path: wtPath }
  }
  if (Object.keys(raw).some((key) => key !== 'base' && key !== 'branch' && key !== 'repositories'))
    throw new PreviewError('unexpected_field')
  const { base, branch, repositories: rawRepositories } = raw
  if (
    typeof base !== 'string' ||
    !base ||
    base.length > 256 ||
    base.startsWith('-') ||
    base.startsWith('/') ||
    base.endsWith('/') ||
    base.includes('//') ||
    base.includes('..') ||
    base.includes('@{') ||
    // eslint-disable-next-line no-control-regex
    /[\x00-\x20\x7f\ud800-\udfff~^:?*[\\]/u.test(base)
  )
    throw new PreviewError('invalid_request')
  if (branch !== undefined) {
    if (typeof branch !== 'string' || branchProblem(branch) !== null)
      throw new PreviewError('invalid_request')
  }
  let repositories: string[] | undefined
  if (rawRepositories !== undefined) {
    if (
      !Array.isArray(rawRepositories) ||
      rawRepositories.length === 0 ||
      rawRepositories.length > MAX_WORKTREE_REPOSITORIES
    ) {
      throw new PreviewError('invalid_request')
    }
    const seen = new Set<string>()
    repositories = []
    for (const item of rawRepositories) {
      const checked = projectPath(item, hostPlatform)
      if (!seen.has(checked)) {
        seen.add(checked)
        repositories.push(checked)
      }
    }
  }
  return {
    base,
    ...(branch !== undefined ? { branch } : {}),
    ...(repositories !== undefined ? { repositories } : {}),
  }
}

function liveMessage(id: number, data: Record<string, unknown>): LiveMessage {
  const attachments =
    data.attachments === undefined ? undefined : parseAttachments(data.attachments)
  const pluginMentions =
    data.pluginMentions === undefined ? undefined : parsePluginMentions(data.pluginMentions)
  const terminalRefs =
    data.terminalRefs === undefined ? undefined : parseTerminalRefs(data.terminalRefs)
  if (
    data.hostMentions === undefined &&
    (attachments || pluginMentions || terminalRefs) &&
    data.text === ''
  ) {
    return {
      text: '',
      ...(attachments && { attachments }),
      ...(pluginMentions && { pluginMentions }),
      ...(terminalRefs && { terminalRefs }),
    }
  }
  const text =
    data.hostMentions !== undefined && typeof data.text === 'string'
      ? expandComputerMentions(data.text, data.hostMentions)
      : data.text
  const prompt = parseAdapterObject({ v: 1, id, op: 'prompt', text })
  if (!prompt.ok) throw new PreviewError(prompt.error)
  if (prompt.request.op !== 'prompt' || /[\ud800-\udfff]/u.test(prompt.request.text))
    throw new PreviewError('invalid_request')
  return {
    text: prompt.request.text,
    ...(attachments && { attachments }),
    ...(pluginMentions && { pluginMentions }),
    ...(terminalRefs && { terminalRefs }),
  }
}

export function parseLiveRequest(line: string, hostPlatform: Platform = platform): LiveRequest {
  let value: unknown
  try {
    value = JSON.parse(line)
  } catch {
    throw new PreviewError('invalid_json')
  }
  if (typeof value !== 'object' || !value || Array.isArray(value))
    throw new PreviewError('invalid_request')
  const data = value as Record<string, unknown>
  const { op, v } = data
  if (v !== 1) throw new PreviewError('unsupported_version')
  const id = parseSessionIndex(data.id)
  if (id === undefined) throw new PreviewError('invalid_session_id')
  function fields(...keys: string[]): void {
    const allowed = ['v', 'op', 'id', ...keys]
    if (Object.keys(data).some((key) => !allowed.includes(key)))
      throw new PreviewError('unexpected_field')
  }
  switch (op) {
    case 'requests':
      fields('token', 'older', 'refresh')
      if (data.older !== undefined && data.refresh !== undefined)
        throw new PreviewError('unexpected_field')
      return {
        v,
        op,
        id,
        token: numberKey(data.token),
        ...(data.older !== undefined && { older: numberKey(data.older) }),
        ...(data.refresh !== undefined && { refresh: numberKey(data.refresh) }),
      }
    case 'visibility':
      fields('visible')
      if (typeof data.visible !== 'boolean') throw new PreviewError('invalid_request')
      return { op, id, visible: data.visible }
    case 'service': {
      fields('service', 'token', 'data')
      const service = services.find((name) => name === data.service)
      if (!service) throw new PreviewError('unsupported_op')
      const token = numberKey(data.token)
      // Token zero is reserved for unsolicited host events.
      if (!token) throw new PreviewError('invalid_token')
      return { op, id, service, token, data: data.data }
    }
    case 'addproject':
      fields('path')
      return { op, id, path: projectPath(data.path, hostPlatform) }
    case 'checkagent':
      fields('token', 'project', 'agent', 'preview', 'accept', 'model')
      if (
        (data.preview !== undefined && typeof data.preview !== 'boolean') ||
        (data.preview && data.accept !== undefined) ||
        (data.model !== undefined && data.accept === undefined)
      )
        throw new PreviewError('invalid_request')
      return {
        op,
        id,
        token: numberKey(data.token),
        project: optionalProjectPath(data.project, hostPlatform),
        agent: identifier(data.agent),
        ...(data.preview === true && { preview: true }),
        ...(data.accept === undefined ? {} : { accept: numberKey(data.accept) }),
        ...(data.model === undefined ? {} : { model: identifier(data.model) }),
      }
    case 'open':
      fields('session', 'epoch')
      return { op, id, epoch: numberKey(data.epoch), session: identifier(data.session) }
    case 'retry':
    case 'detach':
      fields('epoch')
      return { op, id, epoch: numberKey(data.epoch) }
    case 'create': {
      fields(
        'epoch',
        'project',
        'agent',
        'model',
        'mode',
        'worktree',
        'text',
        'attachments',
        'pluginMentions',
        'terminalRefs',
        'hostMentions',
      )
      const project = optionalProjectPath(data.project, hostPlatform)
      const worktree =
        data.worktree === undefined ? undefined : parseCreateWorktree(data.worktree, hostPlatform)
      if (worktree && project === '') throw new PreviewError('invalid_request')
      return {
        op,
        id,
        epoch: numberKey(data.epoch),
        project,
        agent: identifier(data.agent),
        ...(data.model === undefined ? {} : { model: identifier(data.model) }),
        ...(data.mode === undefined ? {} : { mode: identifier(data.mode) }),
        ...(worktree ? { worktree } : {}),
        ...liveMessage(id, data),
      }
    }
    case 'prompt':
      if (data.unarchive !== undefined && data.unarchive !== true)
        throw new PreviewError('invalid_request')
      fields('unarchive', 'text', 'attachments', 'pluginMentions', 'terminalRefs', 'hostMentions')
      return {
        v,
        op,
        id,
        ...(data.unarchive === true && { unarchive: true as const }),
        ...liveMessage(id, data),
      }
    case 'queue': {
      fields(
        'unarchive',
        'quickReply',
        'text',
        'now',
        'token',
        'attachments',
        'pluginMentions',
        'terminalRefs',
        'hostMentions',
      )
      const token = numberKey(data.token)
      if (typeof data.now !== 'boolean') throw new PreviewError('invalid_now')
      if (data.unarchive !== undefined && data.unarchive !== true)
        throw new PreviewError('invalid_request')
      if (data.quickReply !== undefined && (data.quickReply !== true || !data.now)) {
        throw new PreviewError('invalid_request')
      }
      return {
        v,
        op,
        id,
        token,
        now: data.now,
        ...(data.quickReply === true && { quickReply: true as const }),
        ...(data.unarchive === true && { unarchive: true as const }),
        ...liveMessage(id, data),
      }
    }
    default: {
      const parsed = parseAdapterObject(data, op === 'choose' || op === 'sideask')
      if (!parsed.ok) throw new PreviewError(parsed.error)
      const req = parsed.request
      switch (req.op) {
        case 'sideask':
        case 'sidestop':
        case 'sideunqueue':
        case 'sideclear':
        case 'context':
        case 'threadmedia':
        case 'choose':
          return req
        case 'page':
        case 'cancel':
        case 'resume':
          fields()
          return req
        case 'sendnow':
        case 'unqueue':
          fields('entry')
          return req
        default:
          throw new PreviewError('unsupported_op')
      }
    }
  }
}
