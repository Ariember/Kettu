// Outbound remote terminal service for GPUI `--live` remote host windows.
// Uses only the dedicated RemoteTerminalPort (same online connection as the remote workspace),
// parses remote VT streams in memory, enforces strict project/session/user-owned
// isolation, and never touches local PTYs, local disk, or non-whitelisted RPC methods.
import { Buffer } from 'node:buffer'
import type { Terminal } from './live-terminal-screen'
import type { HostEvent, Project } from '@shared/agent-host'
import type { SurfaceControl } from '@shared/control'
import type { Platform } from '@shared/platform'
import { portErrorCode } from '@shared/port-rpc'
import {
  TERMINAL_FLOW,
  terminalName,
  type TerminalEvent,
  type TerminalInfo,
  type TerminalMethod,
  type TerminalParams,
  type TerminalResult,
} from '@shared/terminal-host'
import { samePath } from '../../../src/agent-host/paths'
import type { RemoteTerminalPort } from './live-remote-hub'
import type { ServiceContext } from './live-services'
import { parseCreateFolder } from './live-terminal-agent'
import { parseFolderKey, resolveTerminalFolders } from './live-terminal-folders'
import {
  activeWorkspaceOf,
  checkTerminalFields,
  createTerminalScreen,
  DEFAULT_TERMINAL_COLS,
  DEFAULT_TERMINAL_ROWS,
  displayTerminalScreen,
  invalidTerminalRequest,
  MAX_TERMINAL_ID,
  parseScrollLines,
  parseSearchParams,
  parseTerminalId,
  parseTerminalInput,
  parseTerminalSize,
  runTerminalSearch,
  terminalSummary,
  type TabSearch,
} from './live-terminal-screen'
import { PreviewError, type SafeErrorCode } from './protocol'

export type { RemoteTerminalPort }

type AllowedRemoteTerminalMethod =
  | 'terminals.list'
  | 'terminals.create'
  | 'terminals.attach'
  | 'terminals.detach'
  | 'terminals.input'
  | 'terminals.resize'
  | 'terminals.ack'
  | 'terminals.rename'
  | 'terminals.kill'
  | 'terminals.restart'

const ALLOWED_REMOTE_TERMINAL_METHODS: ReadonlySet<TerminalMethod> = new Set<TerminalMethod>([
  'terminals.list',
  'terminals.create',
  'terminals.attach',
  'terminals.detach',
  'terminals.input',
  'terminals.resize',
  'terminals.ack',
  'terminals.rename',
  'terminals.kill',
  'terminals.restart',
])

const MAX_QUEUED_DATA_BYTES = TERMINAL_FLOW.replayBytes
const MAX_LABEL_CHARS = 128
const MAX_PATH_CHARS = 32_768
const MAX_SESSION_ID_CHARS = 256

interface Scope {
  id: number
  workspace: string
  baseProject: string
  session: string | null
}

interface BoundRow extends Scope {
  allowedRoots: string[]
  restrictedNotified: boolean
}

type TabPhase = 'attaching' | 'replaying' | 'live'

interface RemoteTab extends Scope {
  allowedRoots: string[]
  info: TerminalInfo
  screen: Terminal
  timer?: NodeJS.Timeout
  search?: TabSearch
  phase: TabPhase
  attached: boolean
  queuedData: string[]
  queuedBytes: number
  unacked: number
  ackInFlight: boolean
  replaySeq: number
  restarting: boolean
  cancelWrites: Set<() => void>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function pathPlatformOf(workspace: string): Platform {
  if (/^[A-Za-z]:[\\/]/.test(workspace) || /^[\\/]{2}[^\\/]/.test(workspace)) {
    return 'win32'
  }
  return 'linux'
}

function sanitizeLabel(value: unknown, fallback: string): string {
  if (typeof value !== 'string') return fallback
  const cleaned = value
    .replace(/[\p{Cc}\u202a-\u202e\u2066-\u2069]/gu, ' ')
    .replace(/[\ud800-\udfff]/gu, '\uFFFD')
    .replace(/\s+/g, ' ')
    .trim()
  if (!cleaned) return fallback
  const chars = Array.from(cleaned)
  return chars.length <= MAX_LABEL_CHARS ? cleaned : chars.slice(0, MAX_LABEL_CHARS).join('')
}

function normalizeControl(value: unknown): SurfaceControl {
  if (!isRecord(value) || typeof value.kind !== 'string') {
    return { kind: 'idle' }
  }
  if (value.kind === 'idle') return { kind: 'idle' }
  if (value.kind === 'agent' || value.kind === 'you' || value.kind === 'asks') {
    return value as SurfaceControl
  }
  return { kind: 'idle' }
}

function normalizeRemoteInfo(raw: unknown): TerminalInfo | null {
  if (!isRecord(raw)) return null
  const id = raw.id
  if (
    typeof id !== 'string' ||
    id.length === 0 ||
    id.length > MAX_TERMINAL_ID ||
    /[\p{Cc}\ud800-\udfff]/u.test(id)
  ) {
    return null
  }
  const projectPath = raw.projectPath
  if (
    typeof projectPath !== 'string' ||
    projectPath.length === 0 ||
    projectPath.length > MAX_PATH_CHARS ||
    /[\p{Cc}\ud800-\udfff]/u.test(projectPath)
  ) {
    return null
  }
  let sessionId: string | null = null
  if (raw.sessionId !== undefined && raw.sessionId !== null) {
    if (
      typeof raw.sessionId !== 'string' ||
      raw.sessionId.length === 0 ||
      raw.sessionId.length > MAX_SESSION_ID_CHARS ||
      /[\p{Cc}\ud800-\udfff]/u.test(raw.sessionId)
    ) {
      return null
    }
    sessionId = raw.sessionId
  }
  const owner =
    raw.owner === undefined || raw.owner === null ? null : (raw.owner as TerminalInfo['owner'])
  const shell = sanitizeLabel(raw.shell, 'shell')
  const title = sanitizeLabel(raw.title, shell)
  const name =
    typeof raw.name === 'string' && raw.name.trim().length > 0
      ? sanitizeLabel(raw.name, '') || null
      : null
  const namedBy = raw.namedBy === 'user' || raw.namedBy === 'agent' ? raw.namedBy : null
  const busy = typeof raw.busy === 'boolean' ? raw.busy : false
  let exitCode: number | null = null
  if (raw.exitCode !== undefined && raw.exitCode !== null) {
    exitCode =
      typeof raw.exitCode === 'number' && Number.isSafeInteger(raw.exitCode) ? raw.exitCode : 1
  }
  const createdAt =
    typeof raw.createdAt === 'number' && Number.isFinite(raw.createdAt) ? raw.createdAt : 0
  const agentAllowed = Boolean(raw.agentAllowed)
  const control = normalizeControl(raw.control)
  const waiting = raw.waiting === 'password' ? 'password' : null
  return {
    id,
    projectPath,
    sessionId,
    shell,
    title,
    name,
    namedBy,
    busy,
    exitCode,
    createdAt,
    owner,
    agentAllowed,
    control,
    waiting,
    localUrl: null,
  }
}

function isUserOwnedTab(info: TerminalInfo): boolean {
  return info.owner === null
}

function matchesScope(
  info: TerminalInfo,
  workspace: string,
  session: string | null,
  platform: Platform,
  allowedRoots?: readonly string[],
): boolean {
  if (!isUserOwnedTab(info) || info.sessionId !== session) return false
  if (allowedRoots && allowedRoots.length > 0) {
    return allowedRoots.some((root) => samePath(info.projectPath, root, platform))
  }
  return samePath(info.projectPath, workspace, platform)
}

function isValidAttachDimension(value: unknown, min: number, max: number): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= min && value <= max
}

export class RemoteTerminalService {
  private readonly tabs = new Map<string, RemoteTab>()
  private readonly opening = new Set<Scope>()
  private readonly bindings = new Map<number, BoundRow>()
  private readonly unsubEvents: () => void
  private readonly unsubAllowed: () => void
  private latestProjects: readonly Project[] | null = null
  private epoch = 0
  private refused = false
  private closed = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly port: RemoteTerminalPort,
  ) {
    this.unsubEvents = this.port.onEvent((event) => this.onTerminalEvent(event))
    this.unsubAllowed = this.port.onAllowedChange((allowed) => this.onAllowedChange(allowed))
  }

  private isPortAllowed(): boolean {
    try {
      return this.port.allowed() === true
    } catch {
      return false
    }
  }

  private isAllowed(): boolean {
    if (this.closed || this.refused) return false
    return this.isPortAllowed()
  }

  private session(id: number): string | null {
    try {
      return this.ctx.session(id)
    } catch (error) {
      if (error instanceof PreviewError && error.code === 'session_not_started') return null
      throw error
    }
  }

  private matchesWorkspace(id: number, expected: string): boolean {
    try {
      return this.ctx.workspace(id, expected) === expected
    } catch {
      return false
    }
  }

  private recordBinding(scope: Scope, allowedRoots: readonly string[] = [scope.workspace]): void {
    this.bindings.set(scope.id, {
      id: scope.id,
      workspace: scope.workspace,
      baseProject: scope.baseProject,
      session: scope.session,
      allowedRoots: [...allowedRoots],
      restrictedNotified: false,
    })
  }

  private cachedProjectsFor(scope: Scope): readonly Project[] {
    const platform = pathPlatformOf(scope.workspace)
    if (
      this.latestProjects !== null &&
      this.latestProjects.some(
        (p) =>
          p &&
          typeof p.path === 'string' &&
          (samePath(p.path, scope.baseProject, platform) ||
            samePath(p.path, scope.workspace, platform)),
      )
    ) {
      return this.latestProjects
    }
    const dir = this.ctx.projectDirectory
    if (!dir) return []
    const byBase = dir.get(scope.baseProject)
    if (byBase) return [byBase]
    const byWorkspace = scope.workspace !== scope.baseProject ? dir.get(scope.workspace) : undefined
    return byWorkspace ? [byWorkspace] : []
  }

  private async fetchRemoteProjectsStrict(): Promise<Project[]> {
    try {
      const projects = await this.ctx.port.request('projects.list', undefined)
      if (!Array.isArray(projects)) throw new PreviewError('request_failed')
      this.latestProjects = projects
      return projects
    } catch (error) {
      throw this.mapRemoteError(error, 'request_failed')
    }
  }

  private onAllowedChange(allowed: boolean): void {
    if (this.closed) return
    if (allowed) {
      this.refused = false
      for (const binding of this.bindings.values()) {
        binding.restrictedNotified = false
      }
      // Never auto-replay or auto-reopen; the user must explicitly open/list again.
      return
    }
    this.refused = false
    this.revokeAccess()
  }

  private revokeAccess(): void {
    if (this.closed) return
    this.epoch++
    this.opening.clear()
    const dropped = [...this.tabs.values()]
    this.tabs.clear()
    for (const tab of dropped) {
      this.disposeTabLocal(tab)
    }
    for (const tab of dropped) {
      this.ctx.emit(tab.id, {
        action: 'removed',
        project: tab.workspace,
        session: tab.session,
        terminal: tab.info.id,
      })
    }
    for (const binding of this.bindings.values()) {
      if (binding.restrictedNotified) continue
      binding.restrictedNotified = true
      this.ctx.emit(binding.id, {
        action: 'restricted',
        project: binding.workspace,
        session: binding.session,
      })
    }
  }

  private dropAllTabsOnDisconnect(): void {
    if (this.closed) return
    this.epoch++
    this.opening.clear()
    const dropped = [...this.tabs.values()]
    this.tabs.clear()
    for (const tab of dropped) {
      this.disposeTabLocal(tab)
    }
    for (const tab of dropped) {
      this.ctx.emit(tab.id, {
        action: 'removed',
        project: tab.workspace,
        session: tab.session,
        terminal: tab.info.id,
      })
    }
  }

  private disposeTabLocal(tab: RemoteTab): void {
    clearTimeout(tab.timer)
    tab.timer = undefined
    tab.queuedData.length = 0
    tab.queuedBytes = 0
    tab.unacked = 0
    for (const cancel of [...tab.cancelWrites]) {
      cancel()
    }
    tab.cancelWrites.clear()
    tab.screen.dispose()
  }

  private safeDetach(terminalId: string): void {
    if (this.refused || !this.isPortAllowed()) return
    void this.port.request('terminals.detach', { id: terminalId }).catch(() => undefined)
  }

  private mapRemoteError(error: unknown, fallback: SafeErrorCode): PreviewError {
    if (error instanceof PreviewError) {
      if (error.code === 'operation_restricted') {
        this.refused = true
        this.revokeAccess()
        return error
      }
      if (error.code === 'agent_unavailable' || error.code === 'session_closed') {
        if (!this.isAllowed()) {
          this.revokeAccess()
        } else {
          this.dropAllTabsOnDisconnect()
        }
        return error
      }
      return error
    }
    const code = portErrorCode(error)
    if (code === 'terminal_not_allowed' || code === 'forbidden' || code === 'window_revoked') {
      this.refused = true
      this.revokeAccess()
      return new PreviewError('operation_restricted')
    }
    if (code === 'restricted') {
      if (!this.isAllowed()) this.revokeAccess()
      return new PreviewError('operation_restricted')
    }
    if (code === 'host_offline' || code === 'host_restarted' || code === 'unavailable') {
      if (!this.isAllowed()) {
        this.revokeAccess()
      } else {
        this.dropAllTabsOnDisconnect()
      }
      return new PreviewError('agent_unavailable')
    }
    if (code === 'not_found') return new PreviewError('not_found')
    if (code === 'invalid_params') return new PreviewError('invalid_request')
    if (code === 'busy') return new PreviewError('session_busy')
    if (code === 'unsupported' || code === 'unknown_method') {
      return new PreviewError('unsupported_op')
    }
    if (code === 'timeout') return new PreviewError('request_failed')
    return new PreviewError(fallback)
  }

  private async rpc<M extends AllowedRemoteTerminalMethod>(
    method: M,
    params: TerminalParams<M>,
    fallback: SafeErrorCode,
  ): Promise<TerminalResult<M>> {
    if (this.closed) throw new PreviewError('session_closed')
    if (!this.isAllowed()) {
      this.revokeAccess()
      throw new PreviewError('operation_restricted')
    }
    if (!ALLOWED_REMOTE_TERMINAL_METHODS.has(method)) {
      throw new PreviewError('operation_restricted')
    }
    if (method === 'terminals.create' && isRecord(params)) {
      const createParams: Record<string, unknown> = params
      if (
        Object.prototype.hasOwnProperty.call(createParams, 'command') &&
        createParams.command !== undefined
      ) {
        throw new PreviewError('operation_restricted')
      }
    }
    try {
      return await this.port.request(method, params)
    } catch (error) {
      throw this.mapRemoteError(error, fallback)
    }
  }

  private schedule(tab: RemoteTab): void {
    if (tab.timer || this.closed || !this.isAllowed()) return
    const expectedEpoch = this.epoch
    tab.timer = setTimeout(() => {
      tab.timer = undefined
      if (
        this.closed ||
        this.epoch !== expectedEpoch ||
        !this.isAllowed() ||
        this.tabs.get(tab.info.id) !== tab ||
        this.session(tab.id) !== tab.session ||
        !this.matchesWorkspace(tab.id, tab.workspace)
      ) {
        return
      }
      this.ctx.emit(tab.id, {
        action: 'screen',
        project: tab.workspace,
        session: tab.session,
        ...terminalSummary(tab.info, tab.screen),
        ...displayTerminalScreen(tab.screen, tab.search),
      })
      if (tab.unacked > 0) {
        this.flushAck(tab)
      }
    }, 16)
  }

  private flushAck(tab: RemoteTab): void {
    if (
      this.closed ||
      !this.isAllowed() ||
      this.tabs.get(tab.info.id) !== tab ||
      tab.ackInFlight ||
      tab.unacked <= 0
    ) {
      return
    }
    const chars = tab.unacked
    tab.unacked = 0
    tab.ackInFlight = true
    const expectedEpoch = this.epoch
    void this.rpc('terminals.ack', { id: tab.info.id, chars }, 'request_failed')
      .catch(() => undefined)
      .finally(() => {
        tab.ackInFlight = false
        if (
          !this.closed &&
          this.epoch === expectedEpoch &&
          this.isAllowed() &&
          this.tabs.get(tab.info.id) === tab &&
          tab.unacked > 0
        ) {
          this.flushAck(tab)
        }
      })
  }

  private writeScreenAsync(tab: RemoteTab, data: string): Promise<boolean> {
    if (!data) return Promise.resolve(true)
    const expectedEpoch = this.epoch
    return new Promise<boolean>((resolve) => {
      let settled = false
      const finish = (ok: boolean): void => {
        if (settled) return
        settled = true
        tab.cancelWrites.delete(cancel)
        resolve(ok)
      }
      const cancel = (): void => finish(false)
      tab.cancelWrites.add(cancel)
      try {
        tab.screen.write(data, () => {
          const alive =
            !this.closed &&
            this.epoch === expectedEpoch &&
            this.isAllowed() &&
            this.tabs.get(tab.info.id) === tab
          finish(alive)
        })
      } catch {
        finish(false)
      }
    })
  }

  private writeLiveData(tab: RemoteTab, data: string): void {
    if (
      this.closed ||
      !this.isAllowed() ||
      this.tabs.get(tab.info.id) !== tab ||
      data.length === 0
    ) {
      return
    }
    const expectedEpoch = this.epoch
    const len = data.length
    tab.screen.write(data, () => {
      if (
        this.closed ||
        this.epoch !== expectedEpoch ||
        !this.isAllowed() ||
        this.tabs.get(tab.info.id) !== tab
      ) {
        return
      }
      if (tab.search) tab.search.dirty = true
      tab.unacked += len
      if (tab.unacked >= TERMINAL_FLOW.ackChars) {
        this.flushAck(tab)
      }
      this.schedule(tab)
    })
  }

  private onTerminalEvent(event: TerminalEvent): void {
    if (this.closed || !this.isAllowed() || !isRecord(event)) return
    switch (event.type) {
      case 'terminal.data': {
        if (typeof event.id !== 'string' || typeof event.data !== 'string') return
        const tab = this.tabs.get(event.id)
        if (!tab) return
        if (tab.phase === 'attaching') {
          // Arrived before `terminals.attach` resolved; already included in its replay snapshot.
          return
        }
        if (tab.phase === 'replaying') {
          const bytes = Buffer.byteLength(event.data)
          if (tab.queuedBytes + bytes <= MAX_QUEUED_DATA_BYTES) {
            tab.queuedData.push(event.data)
            tab.queuedBytes += bytes
          }
          return
        }
        this.writeLiveData(tab, event.data)
        return
      }
      case 'terminal.replay': {
        if (typeof event.id !== 'string' || typeof event.replay !== 'string') return
        const tab = this.tabs.get(event.id)
        if (!tab || tab.phase === 'attaching') return
        // Per terminal-host contract, replay characters are never acknowledged.
        tab.unacked = 0
        tab.queuedData.length = 0
        tab.queuedBytes = 0
        tab.phase = 'replaying'
        const seq = ++tab.replaySeq
        const expectedEpoch = this.epoch
        tab.screen.reset()
        void this.writeScreenAsync(tab, event.replay).then((ok) => {
          if (
            !ok ||
            this.closed ||
            this.epoch !== expectedEpoch ||
            !this.isAllowed() ||
            this.tabs.get(tab.info.id) !== tab ||
            tab.replaySeq !== seq
          ) {
            return
          }
          if (tab.search) tab.search.dirty = true
          tab.phase = 'live'
          const queued = tab.queuedData.splice(0)
          tab.queuedBytes = 0
          for (const chunk of queued) {
            this.writeLiveData(tab, chunk)
          }
          this.schedule(tab)
        })
        return
      }
      case 'terminal.info': {
        const rawInfo = event.info
        if (!isRecord(rawInfo) || typeof rawInfo.id !== 'string') return
        const tab = this.tabs.get(rawInfo.id)
        const info = normalizeRemoteInfo(rawInfo)
        if (!tab) {
          // A newly created terminal must pass the same scoped list and attach checks as
          // existing tabs. The broadcast supplies no path or permission to the desktop.
          if (
            !info?.sessionId ||
            !isUserOwnedTab(info) ||
            this.ctx.sessionDirectory?.get(info.sessionId)?.origin !== 'bot_main'
          ) {
            return
          }
          for (const binding of this.bindings.values()) {
            if (
              binding.session !== info.sessionId ||
              !matchesScope(
                info,
                binding.workspace,
                binding.session,
                pathPlatformOf(binding.workspace),
                binding.allowedRoots,
              ) ||
              !this.matchesWorkspace(binding.id, binding.workspace)
            ) {
              continue
            }
            this.ctx.emit(binding.id, {
              action: 'botTerminalRefresh',
              project: binding.workspace,
              session: binding.session,
            })
          }
          return
        }
        if (
          !info ||
          !matchesScope(
            info,
            tab.workspace,
            tab.session,
            pathPlatformOf(tab.workspace),
            tab.allowedRoots,
          )
        ) {
          this.tabs.delete(tab.info.id)
          this.disposeTabLocal(tab)
          this.safeDetach(tab.info.id)
          this.ctx.emit(tab.id, {
            action: 'removed',
            project: tab.workspace,
            session: tab.session,
            terminal: tab.info.id,
          })
          return
        }
        tab.info = info
        this.schedule(tab)
        return
      }
      case 'terminal.removed': {
        if (typeof event.id !== 'string') return
        const tab = this.tabs.get(event.id)
        if (!tab) return
        this.tabs.delete(event.id)
        this.disposeTabLocal(tab)
        this.ctx.emit(tab.id, {
          action: 'removed',
          project: tab.workspace,
          session: tab.session,
          terminal: tab.info.id,
        })
        return
      }
    }
  }

  private async verifySessionScope(scope: Scope): Promise<void> {
    if (scope.session === null) return
    const platform = pathPlatformOf(scope.workspace)
    const result = await this.ctx.port.request('sessions.summary', { sessionId: scope.session })
    const summaryRow = result?.summary ?? null
    if (
      !summaryRow ||
      summaryRow.id !== scope.session ||
      activeWorkspaceOf(summaryRow, platform) !== scope.workspace
    ) {
      throw new PreviewError('operation_restricted')
    }
    scope.baseProject = summaryRow.projectPath || scope.workspace
  }

  private scopeStillValid(scope: Scope, startEpoch: number): boolean {
    return (
      !this.closed &&
      this.epoch === startEpoch &&
      this.isAllowed() &&
      this.opening.has(scope) &&
      this.session(scope.id) === scope.session &&
      this.matchesWorkspace(scope.id, scope.workspace)
    )
  }

  private async attachTab(tab: RemoteTab, startEpoch: number): Promise<boolean> {
    const result = await this.rpc('terminals.attach', { id: tab.info.id }, 'request_failed')
    if (
      this.closed ||
      this.epoch !== startEpoch ||
      !this.isAllowed() ||
      this.tabs.get(tab.info.id) !== tab
    ) {
      this.safeDetach(tab.info.id)
      return false
    }
    tab.attached = true
    tab.unacked = 0
    tab.phase = 'replaying'
    const attachedRecord = result as
      { replay?: unknown; cols?: unknown; rows?: unknown } | undefined
    const cols = attachedRecord?.cols
    const rows = attachedRecord?.rows
    if (isValidAttachDimension(cols, 2, 400) && isValidAttachDimension(rows, 1, 160)) {
      if (tab.screen.cols !== cols || tab.screen.rows !== rows) {
        tab.screen.resize(cols, rows)
      }
    }
    const replay = typeof attachedRecord?.replay === 'string' ? attachedRecord.replay : ''
    if (replay.length > 0) {
      const ok = await this.writeScreenAsync(tab, replay)
      if (
        !ok ||
        this.closed ||
        this.epoch !== startEpoch ||
        !this.isAllowed() ||
        this.tabs.get(tab.info.id) !== tab
      ) {
        return false
      }
      if (tab.search) tab.search.dirty = true
    }
    tab.phase = 'live'
    const queued = tab.queuedData.splice(0)
    tab.queuedBytes = 0
    for (const chunk of queued) {
      this.writeLiveData(tab, chunk)
    }
    this.schedule(tab)
    return true
  }

  private async createRemoteTab(
    scope: Scope,
    dimensions: { cols: number; rows: number },
    startEpoch: number,
    options: {
      folder?: string
      targetProjectPath?: string
      allowedRoots: readonly string[]
    },
  ): Promise<RemoteTab> {
    const targetRoot = options.targetProjectPath ?? scope.workspace
    const folder = options.folder
    let rawInfo: TerminalResult<'terminals.create'>
    try {
      rawInfo = await this.rpc(
        'terminals.create',
        {
          projectPath: targetRoot,
          ...(folder !== undefined ? { folder } : {}),
          cols: dimensions.cols,
          rows: dimensions.rows,
          ...(scope.session === null ? {} : { sessionId: scope.session }),
        },
        'create_failed',
      )
    } catch (error) {
      // A host-side folder restriction (missing folder or symlink escaping the project) fails only
      // this create request without revoking access to the remote terminal panel as a whole.
      if (
        (folder !== undefined || targetRoot !== scope.workspace) &&
        error instanceof PreviewError &&
        error.code === 'operation_restricted' &&
        this.isAllowed()
      ) {
        throw new PreviewError('create_failed')
      }
      throw error
    }
    const info = normalizeRemoteInfo(rawInfo)
    const platform = pathPlatformOf(scope.workspace)
    if (
      !info ||
      !matchesScope(info, scope.workspace, scope.session, platform, options.allowedRoots)
    ) {
      if (info) this.safeDetach(info.id)
      throw new PreviewError('create_failed')
    }
    if (!this.scopeStillValid(scope, startEpoch)) {
      this.safeDetach(info.id)
      throw this.isAllowed()
        ? new PreviewError('session_closed')
        : new PreviewError('operation_restricted')
    }
    const existing = this.tabs.get(info.id)
    if (existing) {
      this.tabs.delete(info.id)
      this.disposeTabLocal(existing)
    }
    const screen = createTerminalScreen(dimensions.cols, dimensions.rows)
    const tab: RemoteTab = {
      ...scope,
      allowedRoots: [...options.allowedRoots],
      info,
      screen,
      phase: 'attaching',
      attached: false,
      queuedData: [],
      queuedBytes: 0,
      unacked: 0,
      ackInFlight: false,
      replaySeq: 0,
      restarting: false,
      cancelWrites: new Set(),
    }
    this.tabs.set(info.id, tab)
    try {
      const ok = await this.attachTab(tab, startEpoch)
      if (!ok || !this.scopeStillValid(scope, startEpoch) || this.tabs.get(info.id) !== tab) {
        if (this.tabs.get(info.id) === tab) {
          this.tabs.delete(info.id)
          this.disposeTabLocal(tab)
        }
        throw this.isAllowed()
          ? new PreviewError('session_closed')
          : new PreviewError('operation_restricted')
      }
      return tab
    } catch (error) {
      if (this.tabs.get(info.id) === tab) {
        this.tabs.delete(info.id)
        this.disposeTabLocal(tab)
      }
      if (error instanceof PreviewError && error.code === 'operation_restricted') {
        throw error
      }
      this.safeDetach(info.id)
      if (error instanceof PreviewError) throw error
      throw new PreviewError('create_failed')
    }
  }

  private async listRemoteTabs(
    scope: Scope,
    startEpoch: number,
    allowedRoots: readonly string[],
  ): Promise<RemoteTab[]> {
    const rawList = await this.rpc(
      'terminals.list',
      allowedRoots.length > 1 ? {} : { projectPath: scope.workspace },
      'request_failed',
    )
    if (!this.scopeStillValid(scope, startEpoch)) {
      throw this.isAllowed()
        ? new PreviewError('session_closed')
        : new PreviewError('operation_restricted')
    }
    if (!Array.isArray(rawList)) {
      throw new PreviewError('request_failed')
    }
    const platform = pathPlatformOf(scope.workspace)
    const eligible: TerminalInfo[] = []
    const seenIds = new Set<string>()
    for (const item of rawList) {
      const info = normalizeRemoteInfo(item)
      if (!info || seenIds.has(info.id)) continue
      if (!matchesScope(info, scope.workspace, scope.session, platform, allowedRoots)) continue
      seenIds.add(info.id)
      eligible.push(info)
    }
    eligible.sort((a, b) => a.createdAt - b.createdAt)

    // Drop any local tabs for this row that no longer exist or no longer belong to this scope.
    for (const tab of [...this.tabs.values()]) {
      if (tab.id !== scope.id) continue
      if (
        tab.workspace !== scope.workspace ||
        tab.session !== scope.session ||
        !seenIds.has(tab.info.id)
      ) {
        this.tabs.delete(tab.info.id)
        this.disposeTabLocal(tab)
        if (!seenIds.has(tab.info.id)) {
          this.safeDetach(tab.info.id)
        }
        this.ctx.emit(tab.id, {
          action: 'removed',
          project: tab.workspace,
          session: tab.session,
          terminal: tab.info.id,
        })
      }
    }

    const toAttach: RemoteTab[] = []
    const ordered: RemoteTab[] = []

    for (const info of eligible) {
      const existing = this.tabs.get(info.id)
      if (existing) {
        if (
          existing.id === scope.id &&
          existing.workspace === scope.workspace &&
          existing.session === scope.session
        ) {
          existing.info = info
          existing.baseProject = scope.baseProject
          existing.allowedRoots = [...allowedRoots]
          this.schedule(existing)
          ordered.push(existing)
          continue
        }
        // Reclaim only if the previous row no longer points to that workspace/session.
        if (
          this.session(existing.id) !== existing.session ||
          !this.matchesWorkspace(existing.id, existing.workspace)
        ) {
          existing.id = scope.id
          existing.workspace = scope.workspace
          existing.baseProject = scope.baseProject
          existing.session = scope.session
          existing.allowedRoots = [...allowedRoots]
          existing.info = info
          this.schedule(existing)
          ordered.push(existing)
        }
        continue
      }
      const screen = createTerminalScreen(DEFAULT_TERMINAL_COLS, DEFAULT_TERMINAL_ROWS)
      const tab: RemoteTab = {
        ...scope,
        allowedRoots: [...allowedRoots],
        info,
        screen,
        phase: 'attaching',
        attached: false,
        queuedData: [],
        queuedBytes: 0,
        unacked: 0,
        ackInFlight: false,
        replaySeq: 0,
        restarting: false,
        cancelWrites: new Set(),
      }
      this.tabs.set(info.id, tab)
      toAttach.push(tab)
      ordered.push(tab)
    }

    if (toAttach.length > 0) {
      const attachedOk = new Set<string>()
      await Promise.all(
        toAttach.map(async (tab) => {
          try {
            const ok = await this.attachTab(tab, startEpoch)
            if (ok) {
              attachedOk.add(tab.info.id)
            } else if (this.tabs.get(tab.info.id) === tab) {
              this.tabs.delete(tab.info.id)
              this.disposeTabLocal(tab)
            }
          } catch (error) {
            if (this.tabs.get(tab.info.id) === tab) {
              this.tabs.delete(tab.info.id)
              this.disposeTabLocal(tab)
            }
            if (error instanceof PreviewError && error.code === 'not_found') {
              return
            }
            throw error
          }
        }),
      )
      if (!this.scopeStillValid(scope, startEpoch)) {
        throw this.isAllowed()
          ? new PreviewError('session_closed')
          : new PreviewError('operation_restricted')
      }
      return ordered.filter(
        (tab) =>
          this.tabs.get(tab.info.id) === tab &&
          (!toAttach.includes(tab) || attachedOk.has(tab.info.id)),
      )
    }

    return ordered.filter((tab) => this.tabs.get(tab.info.id) === tab)
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('session_closed')
    if (!this.isAllowed()) {
      this.revokeAccess()
      throw new PreviewError('operation_restricted')
    }
    if (
      !Number.isSafeInteger(id) ||
      id < 0 ||
      !Number.isSafeInteger(token) ||
      token <= 0 ||
      !isRecord(data)
    ) {
      invalidTerminalRequest()
    }
    const raw = data
    const { action, terminal } = raw
    const fields = (...keys: string[]): void => checkTerminalFields(raw, ...keys)
    try {
      const session = this.session(id)
      if (action === 'list' || action === 'create') {
        fields(...(action === 'create' ? ['cols', 'rows', 'folder', 'folderKey'] : []))
        const workspace = this.ctx.workspace(id, raw.project)
        const header = { project: workspace, session, action }
        const dimensions = action === 'create' ? parseTerminalSize(raw.cols, raw.rows) : null
        const createFolder = action === 'create' ? parseCreateFolder(raw.folder) : undefined
        const folderKey = action === 'create' ? parseFolderKey(raw.folderKey) : undefined
        if (folderKey === '') invalidTerminalRequest()
        if (folderKey !== undefined && createFolder !== undefined) invalidTerminalRequest()
        const startEpoch = this.epoch
        const scope: Scope = { id, workspace, baseProject: workspace, session }
        this.opening.add(scope)
        try {
          await this.verifySessionScope(scope)
          const platform = pathPlatformOf(workspace)
          let resolved = resolveTerminalFolders(
            workspace,
            scope.baseProject,
            this.cachedProjectsFor(scope),
            platform,
          )
          if (
            dimensions &&
            folderKey !== undefined &&
            !resolved.candidates.some((item) => item.key === folderKey)
          ) {
            const freshProjects = await this.fetchRemoteProjectsStrict()
            resolved = resolveTerminalFolders(workspace, scope.baseProject, freshProjects, platform)
          }
          if (!this.scopeStillValid(scope, startEpoch)) {
            throw this.isAllowed()
              ? new PreviewError('session_closed')
              : new PreviewError('operation_restricted')
          }
          this.recordBinding(scope, resolved.allowedRoots)
          if (dimensions) {
            let targetProjectPath: string | undefined
            let resolvedFolder = createFolder
            if (folderKey !== undefined) {
              const chosen = resolved.candidates.find((item) => item.key === folderKey)
              if (!chosen) throw new PreviewError('create_failed')
              targetProjectPath = chosen.targetProjectPath
              resolvedFolder = chosen.relativeFolder
            }
            const tab = await this.createRemoteTab(scope, dimensions, startEpoch, {
              ...(targetProjectPath !== undefined ? { targetProjectPath } : {}),
              ...(resolvedFolder !== undefined ? { folder: resolvedFolder } : {}),
              allowedRoots: resolved.allowedRoots,
            })
            return { ...header, tab: terminalSummary(tab.info, tab.screen) }
          }
          const tabs = await this.listRemoteTabs(scope, startEpoch, resolved.allowedRoots)
          if (!this.scopeStillValid(scope, startEpoch)) {
            throw this.isAllowed()
              ? new PreviewError('session_closed')
              : new PreviewError('operation_restricted')
          }
          return {
            ...header,
            tabs: tabs.map((tab) => terminalSummary(tab.info, tab.screen)),
            folderOptions: resolved.options,
            preservedDraftCount: 0,
            reclaimedCount: 0,
          }
        } finally {
          this.opening.delete(scope)
        }
      }

      if (action === 'takeOver' || action === 'handBack') {
        throw new PreviewError('operation_restricted')
      }
      if (
        typeof action !== 'string' ||
        !['input', 'resize', 'scroll', 'search', 'clear', 'rename', 'restart', 'kill'].includes(
          action,
        )
      ) {
        invalidTerminalRequest()
      }

      const terminalId = parseTerminalId(terminal)
      let workspace: string
      if (action === 'kill') {
        fields('terminal')
        try {
          workspace = this.ctx.workspace(id, raw.project)
        } catch (error) {
          const existing = this.tabs.get(terminalId)
          if (
            existing &&
            existing.id === id &&
            existing.session === session &&
            typeof raw.project === 'string' &&
            existing.workspace === raw.project &&
            isUserOwnedTab(existing.info)
          ) {
            await this.killRemoteTab(existing)
            return { project: existing.workspace, session, action, terminal: terminalId }
          }
          throw error
        }
      } else {
        workspace = this.ctx.workspace(id, raw.project)
      }

      const header = { project: workspace, session, action }
      const tab = this.tabs.get(terminalId)
      if (
        !tab ||
        tab.id !== id ||
        tab.workspace !== workspace ||
        tab.session !== session ||
        !isUserOwnedTab(tab.info)
      ) {
        throw new PreviewError('not_found')
      }

      switch (action) {
        case 'input': {
          fields('terminal', 'text')
          const text = parseTerminalInput(raw.text)
          if (tab.info.exitCode !== null) throw new PreviewError('session_closed')
          if (tab.info.control.kind === 'agent') throw new PreviewError('operation_restricted')
          if (tab.screen.buffer.active.viewportY !== tab.screen.buffer.active.baseY) {
            tab.screen.scrollToBottom()
            this.schedule(tab)
          }
          await this.rpc('terminals.input', { id: terminalId, data: text }, 'request_failed')
          break
        }
        case 'resize': {
          fields('terminal', 'cols', 'rows')
          const { cols, rows } = parseTerminalSize(raw.cols, raw.rows)
          await this.rpc('terminals.resize', { id: terminalId, cols, rows }, 'request_failed')
          if (!this.closed && this.isAllowed() && this.tabs.get(terminalId) === tab) {
            tab.screen.resize(cols, rows)
            if (tab.search) tab.search.dirty = true
            this.schedule(tab)
          }
          break
        }
        case 'scroll': {
          fields('terminal', 'lines')
          const lines = parseScrollLines(raw.lines)
          tab.screen.scrollLines(lines)
          this.schedule(tab)
          break
        }
        case 'search': {
          fields('terminal', 'query', 'caseSensitive', 'regex', 'direction')
          const params = parseSearchParams(raw)
          const { nextSearch, result } = runTerminalSearch(tab.screen, tab.search, params)
          tab.search = nextSearch
          this.schedule(tab)
          return {
            ...header,
            terminal: terminalId,
            ...result,
          }
        }
        case 'clear': {
          fields('terminal')
          tab.screen.reset()
          if (tab.search) tab.search.dirty = true
          this.schedule(tab)
          break
        }
        case 'rename': {
          fields('terminal', 'name')
          if (typeof raw.name !== 'string' || /[\p{Cc}\ud800-\udfff]/u.test(raw.name)) {
            invalidTerminalRequest()
          }
          const parsed = terminalName(raw.name)
          if ('problem' in parsed) invalidTerminalRequest()
          const startEpoch = this.epoch
          const rawRenamed = await this.rpc(
            'terminals.rename',
            { id: terminalId, name: parsed.name ?? '' },
            'request_failed',
          )
          if (
            this.closed ||
            this.epoch !== startEpoch ||
            !this.isAllowed() ||
            this.tabs.get(terminalId) !== tab ||
            this.session(id) !== session ||
            !this.matchesWorkspace(id, workspace)
          ) {
            throw this.isAllowed()
              ? new PreviewError('session_closed')
              : new PreviewError('operation_restricted')
          }
          const renamed = normalizeRemoteInfo(rawRenamed)
          const platform = pathPlatformOf(workspace)
          if (
            renamed &&
            renamed.id === terminalId &&
            matchesScope(renamed, workspace, session, platform, tab.allowedRoots)
          ) {
            tab.info = renamed
            this.schedule(tab)
          }
          return { ...header, terminal: terminalId, tab: terminalSummary(tab.info, tab.screen) }
        }
        case 'restart': {
          fields('terminal')
          if (tab.info.exitCode === null || tab.restarting) {
            throw new PreviewError('operation_restricted')
          }
          const startEpoch = this.epoch
          const scope: Scope = {
            id,
            workspace,
            baseProject: tab.baseProject,
            session,
          }
          tab.restarting = true
          this.opening.add(scope)
          try {
            await this.verifySessionScope(scope)
            if (!this.scopeStillValid(scope, startEpoch) || this.tabs.get(terminalId) !== tab) {
              throw this.isAllowed()
                ? new PreviewError('session_closed')
                : new PreviewError('operation_restricted')
            }
            tab.baseProject = scope.baseProject
            const rawRestarted = await this.rpc(
              'terminals.restart',
              { id: terminalId },
              'create_failed',
            )
            const restarted = normalizeRemoteInfo(rawRestarted)
            const platform = pathPlatformOf(workspace)
            if (
              !restarted ||
              restarted.id !== terminalId ||
              !matchesScope(restarted, workspace, session, platform, tab.allowedRoots)
            ) {
              throw new PreviewError('create_failed')
            }
            if (!this.scopeStillValid(scope, startEpoch) || this.tabs.get(terminalId) !== tab) {
              throw this.isAllowed()
                ? new PreviewError('session_closed')
                : new PreviewError('operation_restricted')
            }
            tab.info = restarted
            tab.unacked = 0
            tab.queuedData.length = 0
            tab.queuedBytes = 0
            tab.screen.reset()
            if (tab.search) tab.search.dirty = true
            this.schedule(tab)
            return { ...header, terminal: terminalId, tab: terminalSummary(tab.info, tab.screen) }
          } finally {
            this.opening.delete(scope)
            tab.restarting = false
          }
        }
        case 'kill': {
          fields('terminal')
          await this.killRemoteTab(tab)
          break
        }
        default:
          invalidTerminalRequest()
      }
      return { ...header, terminal: terminalId }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
    }
  }

  private async killRemoteTab(tab: RemoteTab): Promise<void> {
    try {
      await this.rpc('terminals.kill', { id: tab.info.id }, 'request_failed')
    } catch (error) {
      if (error instanceof PreviewError && error.code === 'not_found') {
        if (this.tabs.get(tab.info.id) === tab) {
          this.tabs.delete(tab.info.id)
          this.disposeTabLocal(tab)
        }
        return
      }
      throw error
    }
    if (this.tabs.get(tab.info.id) === tab) {
      this.tabs.delete(tab.info.id)
      this.disposeTabLocal(tab)
    }
  }

  receive(event: HostEvent): void {
    if (this.closed) return
    if (
      event.type !== 'session.removed' &&
      event.type !== 'session.summary' &&
      event.type !== 'projects.changed'
    ) {
      return
    }
    if (event.type === 'projects.changed') {
      this.latestProjects = event.projects
    }
    const ended = (scope: Scope): boolean => {
      const platform = pathPlatformOf(scope.workspace)
      if (event.type === 'session.removed') return scope.session === event.sessionId
      if (event.type === 'session.summary') {
        if (scope.session !== event.summary.id) return false
        const nextWorkspace = activeWorkspaceOf(event.summary, platform)
        if (nextWorkspace !== scope.workspace) return true
        if (event.summary.projectPath) scope.baseProject = event.summary.projectPath
        return false
      }
      return !event.projects.some(
        (p) => samePath(p.path, scope.baseProject, platform) && !p.archivedAt && !p.missing,
      )
    }
    for (const scope of [...this.opening]) {
      if (ended(scope)) this.opening.delete(scope)
    }
    for (const [id, binding] of [...this.bindings.entries()]) {
      if (ended(binding)) {
        this.bindings.delete(id)
      } else if (
        event.type === 'projects.changed' &&
        this.isAllowed() &&
        this.session(id) === binding.session &&
        this.matchesWorkspace(id, binding.workspace)
      ) {
        const resolved = resolveTerminalFolders(
          binding.workspace,
          binding.baseProject,
          event.projects,
          pathPlatformOf(binding.workspace),
        )
        binding.allowedRoots = [...resolved.allowedRoots]
        for (const tab of this.tabs.values()) {
          if (
            tab.id === id &&
            tab.workspace === binding.workspace &&
            tab.session === binding.session
          ) {
            tab.allowedRoots = [...resolved.allowedRoots]
          }
        }
        this.ctx.emit(id, {
          action: 'folders',
          project: binding.workspace,
          session: binding.session,
          folderOptions: resolved.options,
        })
      }
    }
    for (const tab of [...this.tabs.values()]) {
      const removedByFolder =
        event.type === 'projects.changed' &&
        !tab.allowedRoots.some((root) =>
          samePath(tab.info.projectPath, root, pathPlatformOf(tab.workspace)),
        )
      if (ended(tab) || removedByFolder) {
        this.tabs.delete(tab.info.id)
        this.disposeTabLocal(tab)
        this.safeDetach(tab.info.id)
        this.ctx.emit(tab.id, {
          action: 'removed',
          project: tab.workspace,
          session: tab.session,
          terminal: tab.info.id,
        })
      }
    }
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    this.epoch++
    this.opening.clear()
    this.unsubEvents()
    this.unsubAllowed()
    const tabs = [...this.tabs.values()]
    this.tabs.clear()
    this.bindings.clear()
    this.latestProjects = null
    const detachIds: string[] = []
    for (const tab of tabs) {
      detachIds.push(tab.info.id)
      this.disposeTabLocal(tab)
    }
    // Best-effort detach on this generation's original port only; never kill live remote shells.
    if (!this.refused && this.isPortAllowed() && detachIds.length > 0) {
      await Promise.allSettled(detachIds.map((id) => this.port.request('terminals.detach', { id })))
    }
  }
}
