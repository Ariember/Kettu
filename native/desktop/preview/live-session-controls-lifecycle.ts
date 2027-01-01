// Enterprise session lifecycle controls over the `sessions` desktop service:
// covers sessions.prepare, sessions.discard, sessions.attachEarly,
// sessions.dispatchRemote (plus local target discovery), and sessions.close
// (with running-work pre-flight inspection), plus prepared-session live events.
import { randomUUID } from 'node:crypto'
import { platform } from 'node:process'
import { isDeepStrictEqual } from 'node:util'
import type { AgentStatus, HostEvent, Project, SessionSummary } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import type { RemoteDispatchParams } from '@shared/host-dispatch'
import type { Platform } from '@shared/platform'
import { PortRequestError } from '@shared/port-rpc'
import { isProviderProtocol, PROVIDER_ID_RE, PROVIDER_MAX_MODEL_ID_CHARS } from '@shared/providers'
import type { ConfigOption, SessionProviderView, SlashCommand } from '@shared/thread'
import { samePath } from '../../../src/agent-host/paths'
import { parseAgentCommands } from './live-commands'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export const ATTACH_EARLY_COOLDOWN_MS = 60_000

const MAX_HANDLE_CHARS = 64
const MAX_HOST_ID_CHARS = 128
const MAX_LABEL_CHARS = 160
const MAX_PATH_CHARS = 1024
const MAX_OPTION_KEYS = 32
const MAX_OPTION_ID_CHARS = 128
const MAX_OPTION_VALUE_CHARS = 16_384
const MAX_MODE_CHARS = 64
const MAX_LANG_CHARS = 32
const MAX_TASK_CHARS = 4_000
const MAX_PROMPT_CHARS = 65_536
const MAX_PREPARED_CONFIG_ITEMS = 32
const MAX_PREPARED_COMMANDS = 100
const MAX_PREPARED_NOTICES = 16

const LIFECYCLE_ACTIONS = new Set([
  'prepare',
  'setPreparedOption',
  'discard',
  'attachEarly',
  'listDispatchTargets',
  'dispatchRemote',
  'inspectClose',
  'closeSession',
])

const VALID_PLATFORMS: ReadonlySet<string> = new Set([
  'aix',
  'android',
  'cygwin',
  'darwin',
  'freebsd',
  'haiku',
  'linux',
  'netbsd',
  'openbsd',
  'sunos',
  'win32',
])

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  conflict: 'conflict',
  unavailable: 'request_failed',
}

export interface WirePreparedOption {
  id: string
  name: string
  category?: string
  value: string | boolean
  choiceCount: number
}

export interface WirePreparedSession {
  preparedHandle: string
  commandsHandle: string
  agentId: AgentId
  projectPath: string | null
  parentHandle: string | null
  openedAt: number
  provider: SessionProviderView | null
  options: WirePreparedOption[]
  commandCount: number
  notices: string[]
}

export interface WireDispatchProject {
  path: string
  name: string
}

export interface WireDispatchAgent {
  id: AgentId
  name: string
  harnessId: string
  state: 'ready' | 'needs_sign_in'
}

export interface PreparedCreateMatch {
  agentId: AgentId
  projectPath: string | null
  parentId?: string | null
  worktree?: unknown
  role?: string | null
  provider?: SessionProviderView | null
}

// The native broker retains a local draft, without a live agent session.
// A worker may consume its settings but must never pass its id to a CLI.
export interface NativePreparation {
  preparedHandle: string
  commandsHandle: string
  sessionId: string
  agentId: AgentId
  projectPath?: string
  parentId?: string
  parentHandle?: string
  openedAt: number
  provider?: SessionProviderView
  explicitOfficial?: boolean
  options?: WirePreparedOption[]
  optionOverrides?: Record<string, string | boolean>
}

interface HeldPrepared {
  native?: NativePreparation
  handle: string
  commandsHandle: string
  commands: SlashCommand[] | null
  sessionId: string
  agentId: AgentId
  projectPath: string | null
  parentId: string | null
  parentHandle: string | null
  openedAt: number
  provider: SessionProviderView | null
  options: WirePreparedOption[]
  commandCount: number
  notices: string[]
}

type LifecycleRequest =
  | {
      action: 'prepare'
      agentId: AgentId
      projectPath: string | null
      parentHandle?: string
      options?: Record<string, string | boolean>
      provider?: SessionProviderView | null
      replace?: boolean
    }
  | {
      action: 'setPreparedOption'
      preparedHandle: string
      optionId: string
      value: string | boolean
    }
  | { action: 'discard'; preparedHandle?: string }
  | { action: 'attachEarly'; handle: string; force?: boolean }
  | { action: 'listDispatchTargets'; handle: string }
  | {
      action: 'dispatchRemote'
      handle: string
      targetHostId: string | null
      targetHostName?: string
      targetHostPlatform?: Platform
      targetProjectPath: string | null
      targetProjectName?: string | null
      targetAgentId: AgentId
      targetAgentName?: string
      taskText: string
      promptText?: string
      mode?: string
      worktree?: boolean
      language?: string
    }
  | { action: 'inspectClose'; handle: string }
  | { action: 'closeSession'; handle: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControl(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdfff) {
      if (code <= 0xdbff && i + 1 < value.length) {
        const next = value.charCodeAt(i + 1)
        if (next >= 0xdc00 && next <= 0xdfff) {
          i += 1
          continue
        }
      }
      return true
    }
    if (code === 0x7f || (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d)) {
      return true
    }
  }
  return false
}

function assertAllowedKeys(obj: Record<string, unknown>, allowed: readonly string[]): void {
  const set = new Set(allowed)
  for (const key of Object.keys(obj)) {
    if (!set.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseHandle(value: unknown): string {
  if (typeof value !== 'string' || !value || value.length > MAX_HANDLE_CHARS || hasControl(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseAgentId(value: unknown): AgentId {
  if (typeof value !== 'string' || !isAgentId(value) || harnessOf(value) === 'fake-agent') {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseBoundedText(value: unknown, max: number, allowEmpty = false): string {
  if (typeof value !== 'string' || value.length > max || hasControl(value)) {
    throw new PreviewError('invalid_request')
  }
  if (!allowEmpty && value.trim().length === 0) throw new PreviewError('invalid_request')
  return value
}

function sanitizeText(value: unknown, max: number): string {
  if (typeof value !== 'string') return ''
  let out = ''
  for (let i = 0; i < value.length && out.length < max; i += 1) {
    const code = value.charCodeAt(i)
    if (code === 0x7f || (code < 0x20 && code !== 0x09 && code !== 0x0a)) continue
    out += value[i]!
  }
  return out
}

function parseProvider(value: unknown): SessionProviderView | null {
  if (value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  assertAllowedKeys(value, ['providerId', 'model', 'protocol'])
  if (typeof value.providerId !== 'string' || !PROVIDER_ID_RE.test(value.providerId)) {
    throw new PreviewError('invalid_request')
  }
  if (
    typeof value.model !== 'string' ||
    !value.model.trim() ||
    value.model.length > PROVIDER_MAX_MODEL_ID_CHARS ||
    hasControl(value.model)
  ) {
    throw new PreviewError('invalid_request')
  }
  let protocol: SessionProviderView['protocol']
  if (value.protocol !== undefined) {
    if (!isProviderProtocol(value.protocol)) throw new PreviewError('invalid_request')
    protocol = value.protocol
  }
  return {
    providerId: value.providerId,
    model: value.model,
    ...(protocol !== undefined ? { protocol } : {}),
  }
}

function sanitizeProvider(raw: unknown): SessionProviderView | null {
  if (!isRecord(raw)) return null
  if (typeof raw.providerId !== 'string' || !PROVIDER_ID_RE.test(raw.providerId)) return null
  if (
    typeof raw.model !== 'string' ||
    !raw.model.trim() ||
    raw.model.length > PROVIDER_MAX_MODEL_ID_CHARS
  ) {
    return null
  }
  const protocol = isProviderProtocol(raw.protocol) ? raw.protocol : undefined
  return {
    providerId: raw.providerId,
    model: raw.model,
    ...(protocol !== undefined ? { protocol } : {}),
  }
}

function parseOptions(value: unknown): Record<string, string | boolean> {
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  const entries = Object.entries(value)
  if (entries.length > MAX_OPTION_KEYS) throw new PreviewError('invalid_request')
  const out: Record<string, string | boolean> = {}
  for (const [k, v] of entries) {
    if (!k || k.length > MAX_OPTION_ID_CHARS || hasControl(k)) {
      throw new PreviewError('invalid_request')
    }
    if (typeof v === 'boolean') {
      out[k] = v
    } else if (typeof v === 'string' && v.length <= MAX_OPTION_VALUE_CHARS && !hasControl(v)) {
      out[k] = v
    } else {
      throw new PreviewError('invalid_request')
    }
  }
  return out
}

function portErrorCode(error: unknown): string | undefined {
  if (error instanceof PortRequestError) return error.code
  if (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    'code' in error &&
    typeof (error as { code?: unknown }).code === 'string'
  ) {
    return (error as { code: string }).code
  }
  return undefined
}

function mapError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  const code = portErrorCode(error)
  if (code && Object.hasOwn(HOST_ERROR_CODES, code)) {
    return new PreviewError(HOST_ERROR_CODES[code]!)
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function projectPreparedOptions(config: readonly ConfigOption[] | undefined): WirePreparedOption[] {
  if (!Array.isArray(config)) return []
  const out: WirePreparedOption[] = []
  for (const item of config) {
    if (out.length >= MAX_PREPARED_CONFIG_ITEMS) break
    if (!item || typeof item.id !== 'string' || !item.id) continue
    const value =
      typeof item.value === 'boolean' || typeof item.value === 'string' ? item.value : ''
    const choiceCount =
      item.type === 'select' && Array.isArray(item.options) ? item.options.length : 0
    out.push({
      id: sanitizeText(item.id, MAX_OPTION_ID_CHARS),
      name: sanitizeText(item.name ?? item.id, 120),
      ...(typeof item.category === 'string' ? { category: sanitizeText(item.category, 40) } : {}),
      value,
      choiceCount,
    })
  }
  return out
}

function projectPreparedNotices(summary: SessionSummary): string[] {
  const notices = summary.prepared?.notices
  if (!Array.isArray(notices)) return []
  const out: string[] = []
  for (const notice of notices) {
    if (out.length >= MAX_PREPARED_NOTICES) break
    if (!notice || typeof notice !== 'object') continue
    const text =
      'message' in notice && typeof notice.message === 'string'
        ? notice.message
        : 'optionId' in notice && typeof notice.optionId === 'string'
          ? notice.optionId
          : ''
    const cleaned = sanitizeText(text, 240).trim()
    if (cleaned) out.push(cleaned)
  }
  return out
}

function toWirePrepared(held: HeldPrepared): WirePreparedSession {
  return {
    preparedHandle: held.handle,
    commandsHandle: held.commandsHandle,
    agentId: held.agentId,
    projectPath: held.projectPath,
    parentHandle: held.parentHandle,
    openedAt: held.openedAt,
    provider: held.provider,
    options: held.options,
    commandCount: held.commandCount,
    notices: held.notices,
  }
}

function isDelegatableAgent(status: AgentStatus): WireDispatchAgent | null {
  if (
    !status ||
    !isAgentId(status.id) ||
    harnessOf(status.id) === 'fake-agent' ||
    status.registered === false ||
    status.disabled ||
    status.hidden ||
    status.uninstalled
  ) {
    return null
  }
  if (
    status.state === 'not-installed' ||
    status.state === 'node-missing' ||
    status.state === 'node-outdated' ||
    status.state === 'installing' ||
    status.state === 'failed'
  ) {
    return null
  }
  if (status.package && !status.package.installed && !status.cli) return null
  const state: WireDispatchAgent['state'] = status.signIn === 'required' ? 'needs_sign_in' : 'ready'
  return {
    id: status.id,
    name: sanitizeText(status.name || status.id, MAX_LABEL_CHARS),
    harnessId: sanitizeText(status.harnessId || harnessOf(status.id), 64),
    state,
  }
}

function parseLifecycleRequest(data: unknown): LifecycleRequest {
  if (!isRecord(data) || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'prepare': {
      assertAllowedKeys(data, [
        'action',
        'agentId',
        'projectPath',
        'parentHandle',
        'options',
        'provider',
        'replace',
      ])
      const agentId = parseAgentId(data.agentId)
      let projectPath: string | null = null
      if (data.projectPath !== null && data.projectPath !== undefined) {
        projectPath = parseBoundedText(data.projectPath, MAX_PATH_CHARS)
      }
      const parentHandle =
        data.parentHandle === undefined ? undefined : parseHandle(data.parentHandle)
      const options = data.options === undefined ? undefined : parseOptions(data.options)
      const provider = data.provider === undefined ? undefined : parseProvider(data.provider)
      if (data.replace !== undefined && typeof data.replace !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'prepare',
        agentId,
        projectPath,
        ...(parentHandle !== undefined ? { parentHandle } : {}),
        ...(options !== undefined ? { options } : {}),
        ...(provider !== undefined ? { provider } : {}),
        ...(data.replace !== undefined ? { replace: data.replace } : {}),
      }
    }
    case 'setPreparedOption': {
      assertAllowedKeys(data, ['action', 'preparedHandle', 'optionId', 'value'])
      const preparedHandle = parseHandle(data.preparedHandle)
      const optionId = parseBoundedText(data.optionId, MAX_OPTION_ID_CHARS)
      const value = data.value
      if (
        typeof value !== 'boolean' &&
        (typeof value !== 'string' || value.length > MAX_OPTION_VALUE_CHARS || hasControl(value))
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'setPreparedOption', preparedHandle, optionId, value }
    }
    case 'discard': {
      assertAllowedKeys(data, ['action', 'preparedHandle'])
      const preparedHandle =
        data.preparedHandle === undefined ? undefined : parseHandle(data.preparedHandle)
      return {
        action: 'discard',
        ...(preparedHandle !== undefined ? { preparedHandle } : {}),
      }
    }
    case 'attachEarly': {
      assertAllowedKeys(data, ['action', 'handle', 'force'])
      const handle = parseHandle(data.handle)
      if (data.force !== undefined && typeof data.force !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'attachEarly',
        handle,
        ...(data.force !== undefined ? { force: data.force } : {}),
      }
    }
    case 'listDispatchTargets': {
      assertAllowedKeys(data, ['action', 'handle'])
      return { action: 'listDispatchTargets', handle: parseHandle(data.handle) }
    }
    case 'dispatchRemote': {
      assertAllowedKeys(data, [
        'action',
        'handle',
        'targetHostId',
        'targetHostName',
        'targetHostPlatform',
        'targetProjectPath',
        'targetProjectName',
        'targetAgentId',
        'targetAgentName',
        'taskText',
        'promptText',
        'mode',
        'worktree',
        'language',
      ])
      const handle = parseHandle(data.handle)
      let targetHostId: string | null = null
      if (data.targetHostId !== null && data.targetHostId !== undefined) {
        targetHostId = parseBoundedText(data.targetHostId, MAX_HOST_ID_CHARS).trim()
        if (!targetHostId) throw new PreviewError('invalid_request')
      }
      let targetHostName: string | undefined
      if (data.targetHostName !== undefined) {
        targetHostName = parseBoundedText(data.targetHostName, MAX_LABEL_CHARS).trim()
      }
      let targetHostPlatform: Platform | undefined
      if (data.targetHostPlatform !== undefined) {
        if (
          typeof data.targetHostPlatform !== 'string' ||
          !VALID_PLATFORMS.has(data.targetHostPlatform)
        ) {
          throw new PreviewError('invalid_request')
        }
        targetHostPlatform = data.targetHostPlatform as Platform
      }
      let targetProjectPath: string | null = null
      if (data.targetProjectPath !== null && data.targetProjectPath !== undefined) {
        targetProjectPath = parseBoundedText(data.targetProjectPath, MAX_PATH_CHARS)
      }
      let targetProjectName: string | null | undefined
      if (data.targetProjectName === null) {
        targetProjectName = null
      } else if (data.targetProjectName !== undefined) {
        targetProjectName = parseBoundedText(data.targetProjectName, MAX_LABEL_CHARS)
      }
      const targetAgentId = parseAgentId(data.targetAgentId)
      const targetAgentName =
        data.targetAgentName === undefined
          ? undefined
          : parseBoundedText(data.targetAgentName, MAX_LABEL_CHARS)
      const taskText = parseBoundedText(data.taskText, MAX_TASK_CHARS).trim()
      const promptText =
        data.promptText === undefined
          ? undefined
          : parseBoundedText(data.promptText, MAX_PROMPT_CHARS, true)
      const mode =
        data.mode === undefined ? undefined : parseBoundedText(data.mode, MAX_MODE_CHARS).trim()
      if (data.worktree !== undefined && typeof data.worktree !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      const language =
        data.language === undefined
          ? undefined
          : parseBoundedText(data.language, MAX_LANG_CHARS).trim()
      return {
        action: 'dispatchRemote',
        handle,
        targetHostId,
        ...(targetHostName !== undefined ? { targetHostName } : {}),
        ...(targetHostPlatform !== undefined ? { targetHostPlatform } : {}),
        targetProjectPath,
        ...(targetProjectName !== undefined ? { targetProjectName } : {}),
        targetAgentId,
        ...(targetAgentName !== undefined ? { targetAgentName } : {}),
        taskText,
        ...(promptText !== undefined ? { promptText } : {}),
        ...(mode !== undefined ? { mode } : {}),
        ...(data.worktree !== undefined ? { worktree: data.worktree } : {}),
        ...(language !== undefined ? { language } : {}),
      }
    }
    case 'inspectClose': {
      assertAllowedKeys(data, ['action', 'handle'])
      return { action: 'inspectClose', handle: parseHandle(data.handle) }
    }
    case 'closeSession': {
      assertAllowedKeys(data, ['action', 'handle'])
      return { action: 'closeSession', handle: parseHandle(data.handle) }
    }
    default:
      throw new PreviewError('unsupported_op')
  }
}

export function isSessionLifecycleAction(data: unknown): boolean {
  return isRecord(data) && typeof data.action === 'string' && LIFECYCLE_ACTIONS.has(data.action)
}

export class SessionLifecycle {
  private held: HeldPrepared | null = null
  private prepareSeq = 0
  private readonly discardedIds = new Set<string>()
  private readonly attachAskedAt = new Map<string, number>()

  constructor(
    private readonly ctx: ServiceContext,
    private readonly now: () => number = () => Date.now(),
  ) {}

  async close(): Promise<void> {
    this.prepareSeq += 1
    const current = this.held
    this.held = null
    this.attachAskedAt.clear()
    if (!current || current.native) return
    this.discardedIds.add(current.sessionId)
    await this.ctx.port
      .request('sessions.discard', { sessionId: current.sessionId })
      .catch(() => {})
  }

  restoreNative(value: NativePreparation): void {
    if (this.held || !Number.isSafeInteger(value.openedAt) || value.openedAt < 0)
      throw new PreviewError('conflict')
    const projectPath = value.projectPath === undefined ? null : this.ctx.project(value.projectPath)
    const parent = value.parentHandle === undefined ? null : this.resolveActive(value.parentHandle)
    if (parent?.id !== value.parentId) throw new PreviewError('conflict')
    const provider = parseProvider(value.provider ?? null)
    if (provider && value.explicitOfficial) throw new PreviewError('conflict')
    const options = value.options ?? []
    const native = { ...value, optionOverrides: parseOptions(value.optionOverrides ?? {}), options }
    this.held = {
      native,
      handle: parseHandle(value.preparedHandle),
      commandsHandle: parseHandle(value.commandsHandle),
      sessionId: value.sessionId,
      agentId: parseAgentId(value.agentId),
      parentId: parent?.id ?? null,
      parentHandle: parent?.handle ?? null,
      openedAt: value.openedAt,
      provider,
      projectPath,
      options,
      commandCount: 0,
      commands: null,
      notices: [],
    }
  }

  sleepNative(): NativePreparation | undefined {
    return this.held?.native
  }

  nativeOptions(target: PreparedCreateMatch): NativePreparation | undefined {
    const held = this.held
    if (
      !held?.native ||
      target.worktree ||
      target.role ||
      target.provider !== undefined ||
      target.agentId !== held.agentId ||
      target.projectPath !== held.projectPath ||
      (target.parentId ?? null) !== held.parentId
    )
      return
    return held.native
  }

  /**
   * Claims the held prepared session id for an imminent `sessions.create` without discarding it
   * on the host, matching upstream `actions.ts` / `prepared.ts:claimPreparedForCreate`.
   * Returns `null` when worktree, role, or an explicit provider override prevents adoption.
   */
  claimPreparedForCreate(match: PreparedCreateMatch): string | null {
    if (match.worktree || match.role || match.provider !== undefined) return null
    const current = this.held
    if (!current || current.native) return null
    const wantedParent = match.parentId ?? null
    if (
      current.agentId !== match.agentId ||
      current.projectPath !== match.projectPath ||
      current.parentId !== wantedParent
    ) {
      return null
    }
    this.prepareSeq += 1
    this.held = null
    this.ctx.emit(0, { event: 'preparedChanged', prepared: null, adopted: true })
    return current.sessionId
  }

  /**
   * Reconciles prepared state after `sessions.create` settles (matches upstream `sessionStarted`).
   * If a claimed prepared session was not adopted (create failed or returned a different id),
   * discards it on the host so no idle prepared agent process is leaked.
   */
  async settlePreparedAfterCreate(
    match: Pick<PreparedCreateMatch, 'agentId' | 'projectPath' | 'parentId'>,
    createdSessionId: string | null,
    claimedPreparedId: string | null,
  ): Promise<void> {
    if (claimedPreparedId && createdSessionId !== claimedPreparedId) {
      this.discardedIds.add(claimedPreparedId)
      await this.ctx.port
        .request('sessions.discard', { sessionId: claimedPreparedId })
        .catch(() => {})
    }
    const current = this.held
    const wantedParent = match.parentId ?? null
    if (
      current &&
      current.agentId === match.agentId &&
      current.projectPath === match.projectPath &&
      current.parentId === wantedParent &&
      current.sessionId !== createdSessionId
    ) {
      this.prepareSeq += 1
      this.held = null
      this.ctx.emit(0, { event: 'preparedChanged', prepared: null })
      if (current.native) return
      this.discardedIds.add(current.sessionId)
      await this.ctx.port
        .request('sessions.discard', { sessionId: current.sessionId })
        .catch(() => {})
    }
  }

  private resolveActive(handle: string): { id: string; handle: string } {
    const resolved = this.ctx.sessionDirectory.resolveHandle(handle)
    if (!resolved) throw new PreviewError('not_found')
    if (resolved.archived) throw new PreviewError('operation_restricted')
    return { id: resolved.id, handle: resolved.handle }
  }

  preparedCommands(handle: string) {
    const held = this.held
    if (held?.commandsHandle !== handle) return
    return { agentId: held.agentId, commands: held.commands }
  }

  private matchesTarget(
    summary: SessionSummary,
    target: Pick<HeldPrepared, 'agentId' | 'projectPath' | 'parentId'>,
  ): boolean {
    if (
      summary.origin !== 'user' ||
      summary.bot != null ||
      summary.agentId !== target.agentId ||
      (summary.parentId ?? null) !== target.parentId ||
      typeof summary.projectPath !== 'string'
    )
      return false
    // A scratch session gets a private directory. Children use the parent's project.
    if (target.projectPath === null) return summary.scratch || target.parentId !== null
    return samePath(
      summary.projectPath,
      target.projectPath,
      this.ctx.projectDirectory?.hostPlatform ?? platform,
    )
  }

  private buildHeld(
    summary: SessionSummary,
    projectPath: string | null,
    parentId: string | null,
    parentHandle: string | null,
  ): HeldPrepared {
    const openedAt =
      typeof summary.prepared?.openedAt === 'number' &&
      Number.isSafeInteger(summary.prepared.openedAt)
        ? summary.prepared.openedAt
        : this.now()
    const previous = this.held?.sessionId === summary.id ? this.held : null
    // Older hosts omit commands. /btw needs a conversation, which a draft does not have yet.
    const reported = summary.prepared?.commands
    const commands =
      reported === undefined
        ? []
        : Array.isArray(reported)
          ? parseAgentCommands(reported).filter((command) => command.name !== 'btw')
          : null
    return {
      handle: previous?.handle ?? randomUUID(),
      commandsHandle:
        previous && isDeepStrictEqual(previous.commands, commands)
          ? previous.commandsHandle
          : randomUUID(),
      commands,
      sessionId: summary.id,
      agentId: summary.agentId,
      projectPath,
      parentId,
      parentHandle,
      openedAt,
      provider: sanitizeProvider(summary.provider),
      options: projectPreparedOptions(summary.prepared?.config),
      commandCount: Math.min(commands?.length ?? 0, MAX_PREPARED_COMMANDS),
      notices: projectPreparedNotices(summary),
    }
  }

  receive(event: HostEvent): void {
    if (event.type === 'session.summary') {
      const { summary } = event
      const current = this.held
      if (
        !current ||
        !summary.prepared ||
        summary.status !== 'ready' ||
        !this.matchesTarget(summary, current)
      )
        return
      // Settings changes can replace this window's prepared session for the same target.
      if (current.sessionId !== summary.id && !(summary.prepared.openedAt > current.openedAt))
        return
      const updated = this.buildHeld(
        summary,
        current.projectPath,
        current.parentId,
        current.parentHandle,
      )
      this.held = updated
      this.ctx.emit(0, { event: 'preparedChanged', prepared: toWirePrepared(updated) })
      return
    }
    if (event.type === 'session.removed') {
      this.attachAskedAt.delete(event.sessionId)
      if (this.discardedIds.delete(event.sessionId)) return
      if (this.held?.sessionId !== event.sessionId) return
      // The old session can exit before sessions.prepare returns its replacement.
      this.held = null
      this.ctx.emit(0, { event: 'preparedChanged', prepared: null, exited: true })
    }
  }

  private async discardHeld(expectedHandle?: string): Promise<boolean> {
    const current = this.held
    if (!current) return false
    if (expectedHandle !== undefined && current.handle !== expectedHandle) return false
    this.prepareSeq += 1
    this.held = null
    if (!current.native) {
      this.discardedIds.add(current.sessionId)
      await this.ctx.port.request('sessions.discard', { sessionId: current.sessionId })
    }
    this.ctx.emit(0, { event: 'preparedChanged', prepared: null })
    return true
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    const req = parseLifecycleRequest(data)
    try {
      switch (req.action) {
        case 'prepare': {
          const validatedProject =
            req.projectPath === null ? null : this.ctx.project(req.projectPath)
          let parentId: string | null = null
          let parentHandle: string | null = null
          if (req.parentHandle !== undefined) {
            const parent = this.resolveActive(req.parentHandle)
            parentId = parent.id
            parentHandle = parent.handle
          }
          const prev = this.held
          if (
            prev &&
            !req.replace &&
            prev.agentId === req.agentId &&
            prev.projectPath === validatedProject &&
            prev.parentId === parentId &&
            req.options === undefined &&
            req.provider === undefined
          ) {
            return { action: 'prepare', prepared: toWirePrepared(prev), reused: true }
          }
          const seq = ++this.prepareSeq
          const summary = await this.ctx.port.request('sessions.prepare', {
            agentId: req.agentId,
            projectPath: validatedProject,
            ...(parentId !== null ? { parentId } : {}),
            ...(req.options && Object.keys(req.options).length > 0 ? { options: req.options } : {}),
            ...(req.provider !== undefined ? { provider: req.provider } : {}),
            ...(req.replace ? { replace: true } : {}),
          })
          if (!summary || typeof summary.id !== 'string' || !summary.id) {
            throw new PreviewError('request_failed')
          }
          if (!summary.prepared) {
            // Already adopted concurrently by sessions.create.
            return { action: 'prepare', prepared: null, adopted: true }
          }
          if (seq !== this.prepareSeq) {
            this.discardedIds.add(summary.id)
            void this.ctx.port
              .request('sessions.discard', { sessionId: summary.id })
              .catch(() => {})
            return { action: 'prepare', prepared: this.held ? toWirePrepared(this.held) : null }
          }
          if (
            !this.matchesTarget(summary, {
              agentId: req.agentId,
              projectPath: validatedProject,
              parentId,
            }) ||
            (prev?.sessionId === summary.id && !this.held)
          )
            throw new PreviewError('conflict')
          const previousDifferent =
            this.held && !this.held.native && this.held.sessionId !== summary.id
              ? this.held.sessionId
              : null
          const next = this.buildHeld(summary, validatedProject, parentId, parentHandle)
          this.held = next
          if (previousDifferent) {
            this.discardedIds.add(previousDifferent)
            void this.ctx.port
              .request('sessions.discard', { sessionId: previousDifferent })
              .catch(() => {})
          }
          const wire = toWirePrepared(next)
          this.ctx.emit(0, { event: 'preparedChanged', prepared: wire })
          return { action: 'prepare', prepared: wire, reused: false }
        }
        case 'setPreparedOption': {
          const current = this.held
          if (!current || current.handle !== req.preparedHandle) {
            throw new PreviewError('not_found')
          }
          if (current.native) {
            current.native.optionOverrides = parseOptions({
              ...current.native.optionOverrides,
              [req.optionId]: req.value,
            })
          } else {
            await this.ctx.port.request('sessions.setConfigOption', {
              sessionId: current.sessionId,
              optionId: req.optionId,
              value: req.value,
            })
          }
          const existingIdx = current.options.findIndex((opt) => opt.id === req.optionId)
          if (existingIdx >= 0) {
            current.options[existingIdx] = {
              ...current.options[existingIdx]!,
              value: req.value,
            }
          }
          return {
            action: 'setPreparedOption',
            preparedHandle: current.handle,
            optionId: req.optionId,
            value: req.value,
          }
        }
        case 'discard': {
          const discarded = await this.discardHeld(req.preparedHandle)
          return { action: 'discard', discarded }
        }
        case 'attachEarly': {
          const target = this.resolveActive(req.handle)
          const now = this.now()
          const prev = this.attachAskedAt.get(target.id)
          if (!req.force && prev !== undefined && now - prev < ATTACH_EARLY_COOLDOWN_MS) {
            return {
              action: 'attachEarly',
              handle: target.handle,
              attached: false,
              throttled: true,
            }
          }
          this.attachAskedAt.set(target.id, now)
          await this.ctx.port.request('sessions.attachEarly', { sessionId: target.id })
          return {
            action: 'attachEarly',
            handle: target.handle,
            attached: true,
            throttled: false,
          }
        }
        case 'listDispatchTargets': {
          const target = this.resolveActive(req.handle)
          const [rawProjects, rawAgents] = await Promise.all([
            this.ctx.port.request('projects.list', undefined).catch(() => [] as Project[]),
            this.ctx.port.request('agents.list', undefined).catch(() => [] as AgentStatus[]),
          ])
          const projects: WireDispatchProject[] = []
          for (const project of Array.isArray(rawProjects) ? rawProjects : []) {
            if (!project || project.missing || project.archivedAt != null) continue
            if (typeof project.path !== 'string' || !project.path) continue
            projects.push({
              path: project.path,
              name: sanitizeText(project.name || project.path, MAX_LABEL_CHARS),
            })
          }
          const agents: WireDispatchAgent[] = []
          for (const status of Array.isArray(rawAgents) ? rawAgents : []) {
            const item = isDelegatableAgent(status)
            if (item) agents.push(item)
          }
          return {
            action: 'listDispatchTargets',
            handle: target.handle,
            projects,
            agents,
          }
        }
        case 'dispatchRemote': {
          const origin = this.resolveActive(req.handle)
          const targetProjectPath =
            req.targetHostId === null && req.targetProjectPath !== null
              ? this.ctx.project(req.targetProjectPath)
              : req.targetProjectPath
          const params: RemoteDispatchParams = {
            originSessionId: origin.id,
            targetHostId: req.targetHostId,
            ...(req.targetHostName !== undefined ? { targetHostName: req.targetHostName } : {}),
            ...(req.targetHostPlatform !== undefined
              ? { targetHostPlatform: req.targetHostPlatform }
              : {}),
            targetProjectPath,
            ...(req.targetProjectName !== undefined
              ? { targetProjectName: req.targetProjectName }
              : {}),
            targetAgentId: req.targetAgentId,
            ...(req.targetAgentName !== undefined ? { targetAgentName: req.targetAgentName } : {}),
            taskText: req.taskText,
            promptText: req.promptText && req.promptText.trim() ? req.promptText : req.taskText,
            ...(req.mode !== undefined ? { mode: req.mode } : {}),
            ...(req.worktree !== undefined ? { worktree: req.worktree } : {}),
            language: req.language ?? this.ctx.locale(),
          }
          const finishCreation =
            req.targetHostId === null ? this.ctx.sessionDirectory.beginCreation() : undefined
          let result: Awaited<ReturnType<typeof this.ctx.port.request<'sessions.dispatchRemote'>>>
          try {
            result = await this.ctx.port.request('sessions.dispatchRemote', params)
          } finally {
            finishCreation?.()
          }
          if (
            !result ||
            typeof result.delegationId !== 'string' ||
            !result.delegationId ||
            !result.summary ||
            typeof result.summary.id !== 'string'
          ) {
            throw new PreviewError('request_failed')
          }
          let trackedSession: ReturnType<typeof this.ctx.sessionDirectory.track> | undefined
          if (
            req.targetHostId === null &&
            result.summary.origin === 'user' &&
            !result.summary.prepared &&
            result.summary.archivedAt == null
          ) {
            try {
              trackedSession = this.ctx.sessionDirectory.track(result.summary)
            } catch {
              trackedSession = undefined
            }
          }
          return {
            action: 'dispatchRemote',
            handle: origin.handle,
            delegationId: sanitizeText(result.delegationId, 128),
            targetHostId: req.targetHostId,
            targetAgentId: req.targetAgentId,
            targetProjectPath,
            targetTitle: sanitizeText(result.summary.title ?? req.taskText, MAX_LABEL_CHARS),
            targetSessionHandle: trackedSession?.handle ?? null,
            ...(trackedSession ? { session: trackedSession } : {}),
          }
        }
        case 'inspectClose': {
          const target = this.resolveActive(req.handle)
          let work: Awaited<ReturnType<typeof this.ctx.port.request<'sessions.runningWork'>>> | null
          let unverified = false
          try {
            work = await this.ctx.port.request('sessions.runningWork', {
              sessionIds: [target.id],
            })
          } catch {
            work = null
            unverified = true
          }
          const item = work?.sessions.find((entry) => entry.sessionId === target.id)
          const waiting = typeof item?.waiting === 'number' ? item.waiting : 0
          const turn = Boolean(item?.turn) || waiting > 0
          const tasks = item
            ? (Array.isArray(item.commands) ? item.commands.length : 0) +
              (Array.isArray(item.tasks) ? item.tasks.length : 0) +
              (Array.isArray(item.subagents) ? item.subagents.length : 0) +
              (typeof item.scheduled === 'number' ? item.scheduled : 0) +
              (item.unnamed ? 1 : 0)
            : 0
          return {
            action: 'inspectClose',
            handle: target.handle,
            turn,
            waiting,
            tasks,
            unverified,
          }
        }
        case 'closeSession': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.close', { sessionId: target.id })
          this.attachAskedAt.delete(target.id)
          return { action: 'closeSession', handle: target.handle }
        }
      }
    } catch (error) {
      throw mapError(error)
    }
  }
}
