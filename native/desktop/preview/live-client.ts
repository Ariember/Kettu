import { realpath, stat } from 'node:fs/promises'
import { platform as localPlatform } from 'node:process'
import type {
  AgentAccount,
  AgentOptions,
  AgentStatus,
  HostEvent,
  HostMethod,
  SessionSummary,
} from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import type { MarketKeysPatch, MarketKeyState } from '@shared/marketplace'
import { SESSION_CREATE_SCOPE } from '@shared/pending-send'
import type { Platform } from '@shared/platform'
import { forbiddenToDevices } from '@shared/remote/allow-list'
import type { HostSettingsPart } from '@shared/remote/host-admin'
import type { SettingsPatch } from '@shared/settings'
import { LiveAgentCatalog, LiveAgents, type LiveAgent, type LiveAgentsFrame } from './live-agents'
import type { Resume } from './live-sidecar'
import { LiveSends } from './live-send'
import { readThreadMedia } from './live-thread-media'
import { ProjectDirectory, sameProjectPath } from './live-projects'
import {
  liveProject,
  parseLiveRequest,
  ALLOWED_REMOTE_SERVICES,
  type LiveRequest,
  type LiveResponse,
  type PanelRequest,
} from './live-protocol'
import type { RemoteTerminalPort } from './live-remote-hub'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'
import { ReplicaManager, type HostRequester } from './replica'
import { LiveRequestPages } from './requests'
import { isSideOp } from './side'
import { LiveServices, type DesktopRuntime } from './live-services'
import { SessionDirectory } from './live-sessions'
import { LiveSubagents } from './live-subagents'
import {
  attachPreparedId,
  claimPreparedIdForCreate,
  settlePreparedAfterCreate,
} from './live-sessions-create-adapter'
import { resolveWorkspacePath, sessionWorkspaceFolder } from './live-workspace-folder'

export { LiveAgents }
export { AccountService } from './live-account'
export { SessionsService } from './live-sessions'
export { LiveSettings } from './live-settings'
export { LiveMediaGrantStore } from './live-thread-media'
export { signInMethods } from './live-agent-signin'

type Command = Exclude<LiveRequest, PanelRequest | { op: 'service' | 'visibility' }>
type AgentCheck = Extract<Command, { op: 'checkagent' }>
type Draft = { req: AgentCheck; draft: LiveAgents; agent?: LiveAgent; unwatch?: () => void }
const fallback: Record<Command['op'], SafeErrorCode> = {
  addproject: 'project_add_failed',
  checkagent: 'agent_check_failed',
  create: 'create_failed',
  open: 'watch_failed',
  detach: 'cleanup_failed',
  retry: 'retry_failed',
  prompt: 'prompt_failed',
  choose: 'permission_failed',
  cancel: 'cancel_failed',
  page: 'page_failed',
  queue: 'queue_failed',
  unqueue: 'unqueue_failed',
  sendnow: 'sendnow_failed',
  resume: 'resume_failed',
}

function panelRequest(req: LiveRequest): req is PanelRequest {
  return (
    isSideOp(req.op) || req.op === 'context' || req.op === 'requests' || req.op === 'threadmedia'
  )
}

export { ALLOWED_REMOTE_SERVICES, DESKTOP_LOCAL_SERVICES } from './live-protocol'

// Mirrors REMOTE_HOST_ONLY in src/remote-host/server.ts: methods the remote host invokes on
// a device's port whose answers must never be requested directly by a connected client.
export const REMOTE_HOST_ONLY_METHODS: ReadonlySet<string> = new Set<HostMethod>([
  'media.authorize',
  'artifacts.content',
  'artifacts.runtime',
])

// Aligns the client-side RPC fence strictly with src/remote-host/server.ts authorization:
// forbid only main-only / grantId methods (forbiddenToDevices) and REMOTE_HOST_ONLY_METHODS,
// letting the remote host enforce real server-side authorization for every other HostMethod.
export function isRemoteHostMethodAllowed(method: HostMethod, params: unknown): boolean {
  return !forbiddenToDevices(method, params) && !REMOTE_HOST_ONLY_METHODS.has(method)
}

/**
 * Isolated host-admin adapter for remote marketplace operations (`settings.get`,
 * `settings.update`, and `marketplace.setKeys`), matching `RemoteMarketAdmin` and
 * `MarketImportRemoteAdmin` without touching local desktop settings or key stores.
 */
export interface RemoteMarketAdminAdapter {
  getSettings(): Promise<
    Pick<HostSettingsPart, 'marketplace'> & Partial<Pick<HostSettingsPart, 'cloud'>>
  >
  updateSettings(
    patch: SettingsPatch,
  ): Promise<Pick<HostSettingsPart, 'marketplace'> & Partial<Pick<HostSettingsPart, 'cloud'>>>
  setKeys(patch: MarketKeysPatch): Promise<MarketKeyState>
}

function sameAgentOrder(
  left: readonly AgentId[] | undefined,
  right: readonly AgentId[] | undefined,
): boolean {
  if (left === right) return true
  if (!left || !right || left.length !== right.length) return false
  for (let i = 0; i < left.length; i++) {
    if (left[i] !== right[i]) return false
  }
  return true
}

// A desktop row never changes host identity in this connection. Only visible rows
// hold a replica. Each new subscription gets its own epoch, even for the same row.
export class LiveClient {
  private readonly agentCatalog = new LiveAgentCatalog(() => this.emitAgents())
  private readonly accountKinds = new Map<AgentId, AgentAccount['kind'] | null>()
  private readonly savedModels?: (id: AgentId) => readonly string[]
  private readonly settingsRef?: DesktopRuntime['settings']
  private readonly unsubAgentOrder: Array<() => void> = []
  private lastAgentOrder?: readonly AgentId[]
  private readonly options = new Map<AgentId, AgentOptions>()
  private limitContextChanged?: () => void
  private readonly watchAgentOptions?: DesktopRuntime['watchAgentOptions']
  private readonly drafts = new Map<number, Draft>()
  private readonly activeDraftChecks = new Map<number, AgentCheck>()
  // Only one picker can be open. Browsing it leaves the draft and its effort intact.
  private preview?: Draft
  private readonly checkTasks = new Set<Promise<void>>()
  private readonly replicas: ReplicaManager
  private readonly subagents: LiveSubagents
  private readonly services: LiveServices
  private readonly mediaGrants?: DesktopRuntime['mediaGrants']
  private readonly projects: ProjectDirectory
  private readonly sends: LiveSends
  private readonly sessions = new SessionDirectory(
    (id) => {
      if (
        this.closing ||
        this.drafts.has(id) ||
        this.activeDraftChecks.has(id) ||
        this.preview?.req.id === id
      )
        return true
      const task = this.pending.get(id)
      return task && this.reads.has(task) ? task : !!task
    },
    (id, sessionId, anchor) =>
      !this.closing && this.epochs.has(id) && this.bindings.get(id) === sessionId
        ? this.replicas.forkReplyEntry(id, sessionId, anchor)
        : undefined,
    (session) => {
      if (!this.closing) this.emit({ v: 1, op: 'summary', session })
    },
    (agentId) => this.accountKinds.get(agentId) ?? null,
    (parentId) => this.replicas.refreshChildLinks(parentId),
    (id) => this.replicas.refreshPlanTime(id),
  )
  private readonly beforeCatalog = new Map<string, SessionSummary | null>()
  private readonly bindings = new Map<number, string>()
  private readonly epochs = new Map<number, number>()
  private readonly requestPages = new Map<number, LiveRequestPages>()
  private readonly pending = new Map<number, Promise<void>>()
  private readonly reads = new WeakSet<Promise<void>>()
  private readonly panels = new Set<Promise<void>>()
  private catalogSent = false
  private closing = false

  constructor(
    private readonly port: HostRequester,
    private readonly emit: (frame: LiveResponse) => void,
    runtime?: DesktopRuntime,
    private readonly hostPlatform: Platform = localPlatform,
    private readonly remote = false,
    private readonly remoteTerminal?: RemoteTerminalPort,
    private readonly remoteAdmin?: RemoteMarketAdminAdapter,
    avatarSource?: { targetHostId: string; localPort: import('./live-bot-avatar').BotAvatarPort },
  ) {
    this.projects = new ProjectDirectory(this.hostPlatform, this.remote)
    this.sends = new LiveSends(
      this.port,
      this.remote ? { remote: true } : { grantUploadPath: runtime?.grantUploadPath },
    )
    this.mediaGrants = this.remote ? undefined : runtime?.mediaGrants
    if (!this.remote && runtime?.settings) {
      this.settingsRef = runtime.settings
      this.savedModels = (id) => runtime.settings.snapshot().workflow.customModels[id] ?? []
      this.watchAgentOptions = runtime.watchAgentOptions
      this.syncAgentOrder(runtime.settings.snapshot().agentOrder)
      const unsubExternal = runtime.settings.onExternalChange?.(() => {
        this.syncAgentOrder(runtime.settings.snapshot().agentOrder)
        this.limitContextChanged?.()
      })
      if (unsubExternal) this.unsubAgentOrder.push(unsubExternal)
      const orderSub = (
        runtime.settings as {
          onAgentOrderChange?: (
            listener: (order: readonly AgentId[] | undefined) => void,
          ) => () => void
        }
      ).onAgentOrderChange?.((order) => {
        this.syncAgentOrder(order)
      })
      if (orderSub) this.unsubAgentOrder.push(orderSub)
    }
    const serviceEmit = (frame: LiveResponse): void => {
      emit(frame)
      if (
        !this.remote &&
        !this.closing &&
        frame.op === 'service' &&
        frame.service === 'settings' &&
        !('error' in frame)
      ) {
        this.syncAgentOrder(this.settingsRef?.snapshot().agentOrder)
        this.limitContextChanged?.()
      }
    }
    this.services = new LiveServices(
      {
        port,
        ...(this.remote && avatarSource ? { avatarSource } : {}),
        sessionDirectory: this.sessions,
        onLimitContextChange: (listener) => {
          this.limitContextChanged = listener
          return () => {
            if (this.limitContextChanged === listener) this.limitContextChanged = undefined
          }
        },
        limitContext: () => ({
          loaded: this.agentCatalog.isCalibrated,
          candidates: this.agentCatalog.limitCandidates(this.options),
          settings: this.settingsRef?.snapshot(),
        }),
        projectDirectory: this.projects,
        projectBusy: (path) => {
          if (this.closing) return true
          const known = this.projects.get(path)
          const roots = known?.folders?.length ? known.folders : [path]
          const matches = (candidate: string) =>
            roots.some((root) => sameProjectPath(candidate, root, this.hostPlatform))
          for (const [id, key] of this.bindings) {
            if (!this.epochs.has(id)) continue
            const s = this.sessions.get(key)
            if (s && s.archivedAt == null && !s.scratch && matches(s.projectPath)) return true
          }
          for (const req of this.activeDraftChecks.values()) {
            if (req.project && matches(req.project)) return true
          }
          return Boolean(this.preview?.req.project && matches(this.preview.req.project))
        },
        projectForPin: (handle) => (this.closing ? undefined : this.projects.forPin(handle)),
        restoredProject: async (session) => {
          const row = this.sessions.get(session)
          if (!row || row.archivedAt != null) throw new PreviewError('session_closed')
          if (row.scratch || !row.projectPath) return
          const known = this.projects.get(row.projectPath)
          if (known && !known.missing) return known
          // Unarchiving can re-register a project. Only the exact active root returned by
          // the host may be added to the existing project allowlist.
          const projects = await this.port.request('projects.list', undefined)
          const project = projects.find((p) => p.path === row.projectPath && p.archivedAt == null)
          const current = this.sessions.get(session)
          if (!project || current?.handle !== row.handle || current.archivedAt != null) return
          return this.projects.track(project)
        },
        listed: (session) => this.sessions.has(session),
        activeOptions: (id, epoch) =>
          this.epochs.get(id) === epoch ? this.replicas.activeOptions(id) : undefined,
        draftOptions: (id, preview) => {
          if (this.bindings.has(id) || this.pending.has(id)) return
          if (preview !== undefined) {
            const active = this.preview
            return active?.agent && active.req.id === id && active.req.token === preview
              ? active.draft
              : undefined
          }
          if (!this.activeDraftChecks.has(id)) return this.drafts.get(id)?.draft
        },
        project: (path) => {
          if (typeof path !== 'string') throw new PreviewError('invalid_path')
          return this.project(path)
        },
        workspace: (id, path) => this.workspaceForRow(id, path),
        terminalWorkspace: (id, path) => this.workspaceForRow(id, path, this.boundSession(id)),
        boundSession: (id) => {
          if (this.closing) return undefined
          const active = this.boundSession(id)
          if (active !== undefined) return active
          if (this.bindings.has(id) || this.sessions.rowKey(id) !== undefined) return undefined
          return null
        },
        session: (id) => {
          const key = this.bindings.get(id)
          if (!key || !this.sessions.has(key)) throw new PreviewError('session_not_started')
          return key
        },
        reviewEntry: (id, anchor) => {
          const sessionId = this.boundSession(id)
          return sessionId ? this.replicas.reviewEntry(id, sessionId, anchor) : undefined
        },
        recoverySession: (id) => {
          const sessionId = this.boundSession(id)
          return sessionId ? this.replicas.recoverySession(id, sessionId) : undefined
        },
        paintedLinkMatch: (id, matchText) => {
          const sessionId = this.boundSession(id)
          return sessionId ? this.replicas.hasPaintedMessageMatch(id, sessionId, matchText) : false
        },
        turnTools: (id, anchor) => {
          const sessionId = this.boundSession(id)
          return sessionId ? this.replicas.turnTools(id, sessionId, anchor) : undefined
        },
        rewindTarget: (id, anchor) => {
          const sessionId = this.boundSession(id)
          return sessionId ? this.replicas.rewindTarget(id, sessionId, anchor) : undefined
        },
        terminalRow: (sessionId) => {
          if (this.remote || this.closing || typeof sessionId !== 'string' || !sessionId) {
            return undefined
          }
          if (!this.sessions.has(sessionId)) return undefined
          const summary = this.sessions.get(sessionId)
          if (
            !summary ||
            summary.archivedAt != null ||
            harnessOf(summary.agentId) === 'fake-agent'
          ) {
            return undefined
          }
          let matched: number | undefined
          for (const [rowId, key] of this.bindings) {
            if (key !== sessionId) continue
            if (this.boundSession(rowId) !== sessionId) continue
            if (this.replicas.sessionIdOf(rowId) !== sessionId) continue
            if (matched !== undefined) return undefined
            matched = rowId
          }
          return matched
        },
        replyCommand: (id, anchor, command) => {
          if (this.remote || this.closing) return false
          const sessionId = this.boundSession(id)
          if (!sessionId || typeof anchor !== 'string' || typeof command !== 'string') return false
          return this.replicas.hasReplyCommand(id, sessionId, anchor, command, this.hostPlatform)
        },
      },
      serviceEmit,
      this.remote ? undefined : runtime,
      this.remote,
      this.remote ? this.remoteTerminal : undefined,
      this.remote ? this.remoteAdmin : undefined,
    )
    const computer = !this.remote ? runtime?.computer : undefined
    const marketCalls = !this.remote ? runtime?.marketCalls : undefined
    const openAuthorization =
      typeof marketCalls?.openBrowser === 'function'
        ? async (url: string): Promise<boolean> => {
            if (this.closing || this.remote) return false
            return (await marketCalls.openBrowser(url)) === true
          }
        : undefined
    this.replicas = new ReplicaManager({
      port,
      projectPath: null,
      live: true,
      ...(openAuthorization ? { openAuthorization } : {}),
      ...(computer ? { computerGeneration: (id: string) => computer.generation(id) } : {}),
      reviewCapabilities: this.services.reviewCapabilities(),
      isChild: (parentId, childId) => this.sessions.get(childId)?.parentId === parentId,
      planSessions: this.sessions,
      emit: (frame) => {
        if (this.closing || (frame.op !== 'thread' && frame.op !== 'side' && frame.op !== 'error'))
          return
        const id = frame.id
        if (id === undefined) return
        const epoch = this.epochs.get(id)
        const key = this.bindings.get(id)
        const summary = key && this.sessions.get(key)
        if (epoch === undefined || !summary || !this.sessions.canReadThread(summary.id)) return
        if (frame.op === 'side') {
          this.emit({ ...frame, epoch })
        } else if (frame.op === 'thread') {
          // User titles live in the host index. Thread snapshots carry only the agent's title.
          const info = frame.info && { ...frame.info, title: summary.title }
          this.emit({ ...frame, info, epoch })
          for (const message of frame.messages) {
            if (message.kind === 'subagent') this.subagents.refresh(message.sessionId)
          }
        } else this.emit({ v: 1, op: 'failure', action: 'snapshot', id, error: frame.error, epoch })
      },
    })
    this.subagents = new LiveSubagents(port, this.sessions, this.replicas)
  }

  get remoteMarketAdmin(): RemoteMarketAdminAdapter | undefined {
    return this.remote ? this.remoteAdmin : undefined
  }

  private syncAgentOrder(order: readonly AgentId[] | undefined): void {
    if (this.remote || this.closing) return
    const catalog = this.agentCatalog as LiveAgentCatalog & {
      setOrder?: (next: readonly AgentId[] | undefined) => void
    }
    if (typeof catalog.setOrder !== 'function') return
    if (sameAgentOrder(this.lastAgentOrder, order)) return
    this.lastAgentOrder = order ? [...order] : undefined
    catalog.setOrder(this.lastAgentOrder)
    this.emitAgents()
  }

  private workspaceForRow(id: number, path: unknown, terminalSession?: string): string {
    return resolveWorkspacePath(
      {
        boundKey: (rowId) => this.bindings.get(rowId) ?? this.sessions.rowKey(rowId),
        session: (key) => this.sessions.get(key),
        hasActiveSession: (key) => this.sessions.has(key),
        project: (projectPath) => this.project(projectPath),
      },
      id,
      path,
      this.hostPlatform,
      terminalSession,
    )
  }

  private boundSession(id: number): string | undefined {
    if (this.closing || !this.epochs.has(id)) return undefined
    const key = this.bindings.get(id)
    if (!key || !this.sessions.has(key)) return undefined
    const summary = this.sessions.get(key)
    if (!summary || summary.archivedAt != null) return undefined
    return key
  }

  private emitAgentsFrame(frame: LiveAgentsFrame): void {
    if (this.closing) return
    this.emit({ v: 1, op: 'agents', ...frame })
  }

  private emitAgents(): void {
    if (this.closing || !this.catalogSent) return
    const frame = this.agentCatalog.nextFrame()
    if (frame) this.emitAgentsFrame(frame)
  }

  private visible = true

  sleepState(): Resume | undefined {
    if (
      this.closing ||
      !this.catalogSent ||
      this.pending.size ||
      this.activeDraftChecks.size ||
      this.checkTasks.size ||
      this.panels.size ||
      !this.sends.canSleep() ||
      !this.services.canSleep()
    )
      return
    const rows: Resume['rows'] = {}
    for (const [id, epoch] of this.epochs) {
      const session = this.bindings.get(id)
      if (session) rows[id] = { op: 'open', id, epoch, session }
    }
    for (const [id, { req }] of this.drafts) {
      rows[id] = { op: 'checkagent', id, project: req.project, token: req.token, agent: req.agent }
    }
    return {
      git: this.services.sleepGit(),
      account: this.services.sleepAccount(),
      hosts: this.services.sleepHosts(),
      browserFocus: this.services.sleepBrowserFocus(),
      prepared: this.sessions.preparedSource()?.sleepNative(),
      worktrees: this.services.sleepWorktrees(),
      sshRevision: this.services.sleepSshRevision(),
      archives: this.sessions.archiveState(this.projects.archivedHandles()),
      projects: this.projects.desktopHandles(),
      sessions: this.sessions.desktopHandles(),
      visible: this.visible,
      present: this.services.sleepPresence(),
      preview: this.preview?.req,
      rows,
    }
  }

  async restoreRows(resume: Resume): Promise<void> {
    this.replicas.setWindowVisible((this.visible = resume.visible))
    for (const row of Object.values(resume.rows)) {
      this.processLine(JSON.stringify({ ...row, v: 1 }))
    }
    if (resume.preview) this.processLine(JSON.stringify({ ...resume.preview, v: 1 }))
    // A first prompt must see its original binding and a freshly validated model.
    await Promise.all([...this.pending.values(), ...this.checkTasks])
    await this.services.restoreDesktop(resume)
    if (resume.nativeThemeIcons && !this.remote && this.settingsRef) {
      // The native built-in manifest has generation 1. Initialize the theme
      // store before replaying the first edit or asset request.
      await this.settingsRef.themes.handle({ action: 'themeState', icons: resume.nativeThemeIcons })
    }
  }

  async start(resume?: Resume): Promise<void> {
    const [projects, sessions] = await Promise.all([
      this.port.request('projects.list', undefined),
      this.port.request('sessions.list', { excludeArchived: true }),
    ])
    if (this.closing) return
    // A push can arrive while the project and session lists are still in flight.
    const visible = sessions.filter((s) => !this.beforeCatalog.has(s.id))
    for (const summary of this.beforeCatalog.values()) {
      if (summary) visible.push(summary)
    }
    this.beforeCatalog.clear()
    this.emit({
      v: 1,
      op: 'catalog',
      projects: this.projects.catalog(
        projects,
        new Map(resume?.projects),
        resume?.archives?.archivedProjects,
      ),
      sessions: this.sessions.catalog(visible, new Map(resume?.sessions)),
    })
    this.sessions.resumeArchives(resume?.archives)
    this.catalogSent = true
    if (!this.remote && this.settingsRef) {
      this.syncAgentOrder(this.settingsRef.snapshot().agentOrder)
    }
    this.emitAgents()
    this.services.restoreAccount(resume?.account)
    this.services.restoreHosts(resume?.hosts)
    this.services.resumeSync()
    this.services.resumeHosting(resume?.present, resume?.direct)
  }

  private recordAgentAccount(status: AgentStatus): void {
    if (!isAgentId(status.id) || harnessOf(status.id) === 'fake-agent') return
    const next = status.account?.kind ?? null
    const prev = this.accountKinds.get(status.id) ?? null
    // Keep discovery order for bulk removals, including agents that sign in later.
    this.accountKinds.set(status.id, next)
    if (this.catalogSent && prev !== next) this.sessions.refreshAgentCache(status.id)
  }

  async loadAgents(): Promise<void> {
    if (!this.remote && this.settingsRef) {
      this.syncAgentOrder(this.settingsRef.snapshot().agentOrder)
    }
    const seq = this.agentCatalog.beginLoad()
    let statuses: AgentStatus[]
    try {
      statuses = await this.port.request('agents.list', undefined)
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (this.closing) return
    const agents = this.agentCatalog.calibrate(seq, statuses, (status) => {
      if (!this.closing) this.replicas.receiveAgentStatus(status, true)
    })
    if (agents) {
      const seen = new Set<AgentId>()
      for (const status of statuses) {
        if (isAgentId(status.id) && harnessOf(status.id) !== 'fake-agent') {
          seen.add(status.id)
          this.recordAgentAccount(status)
        }
      }
      for (const [agentId, kind] of [...this.accountKinds]) {
        if (seen.has(agentId)) continue
        this.accountKinds.delete(agentId)
        if (this.catalogSent && kind !== null) this.sessions.refreshAgentCache(agentId)
      }
    }
    // Always emit one calibrated snapshot without discovering when agents.list finishes.
    if (agents && !this.closing) {
      this.emitAgentsFrame({ agents })
      this.limitContextChanged?.()
    }
  }

  async loadAgentOptions(): Promise<void> {
    if (this.remote) return
    const list = await this.port.request('agents.options', undefined)
    // An event may have superseded the initial snapshot while it was in flight.
    for (const entry of list) {
      if (!this.options.has(entry.agentId) && !this.agentCatalog.wasRemoved(entry.agentId))
        this.options.set(entry.agentId, entry)
    }
  }

  private currentDraft(target: Draft): boolean {
    const { req } = target
    return !this.closing && (req.preview ? this.preview : this.drafts.get(req.id)) === target
  }

  private releaseDraft(target?: Draft): void {
    if (!target) return
    target.unwatch?.()
    if (target.req.preview) this.preview = undefined
    else this.drafts.delete(target.req.id)
  }

  private refreshFailed(target: Draft, error: unknown): void {
    if (!this.currentDraft(target)) return
    const { id, token, agent } = target.req
    if (isAgentId(agent)) this.agentCatalog.markFailed(agent)
    this.releaseDraft(target)
    this.emit({
      v: 1,
      op: 'failure',
      action: 'checkagent',
      id,
      token,
      error: toSafeErrorCode(error, fallback.checkagent),
    })
  }

  private refreshDraft(target: Draft, entry?: AgentOptions): void {
    const { req, draft } = target
    if (entry && req.agent !== entry.agentId) return
    const { id, token } = req
    const task = draft
      .refresh(entry)
      .then((agent) => {
        if (!agent || !this.currentDraft(target)) return
        if (req.preview) target.agent = agent
        this.emit({ v: 1, op: 'agent', id, token, agent })
      })
      .catch((error: unknown) => this.refreshFailed(target, error))
      .finally(() => this.checkTasks.delete(task))
    this.checkTasks.add(task)
  }

  private watchOptions(target: Draft, agentId: AgentId, project: string | null): () => void {
    // The host shares an outstanding read. A save during that read must
    // trigger a new fingerprint check after it finishes.
    let reading = false
    let changed = false
    const probe = async () => {
      reading = true
      try {
        do {
          changed = false
          await this.port.request('agents.readOptions', { agentId, projectPath: project })
        } while (changed && this.currentDraft(target))
      } catch (error) {
        this.refreshFailed(target, error)
      } finally {
        reading = false
      }
    }
    const read = () => {
      if (!this.currentDraft(target)) return
      if (reading) {
        changed = true
        return
      }
      const task = probe().finally(() => this.checkTasks.delete(task))
      this.checkTasks.add(task)
    }
    target.unwatch = this.watchAgentOptions?.(agentId, project, read)
    return read
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    if (event.type === 'projects.changed') this.projects.revokeArchived(event.projects)
    this.services.receive(event)
    if (event.type === 'agent.status') {
      this.replicas.receiveAgentStatus(event.status)
      this.agentCatalog.receiveStatus(event.status)
      this.recordAgentAccount(event.status)
      this.emitAgents()
    } else if (event.type === 'agent.removed') {
      this.options.delete(event.agentId)
      const hadAccount = this.accountKinds.get(event.agentId) != null
      this.accountKinds.delete(event.agentId)
      for (const draft of this.drafts.values()) {
        if (draft.req.agent === event.agentId) this.releaseDraft(draft)
      }
      if (this.preview?.req.agent === event.agentId) this.releaseDraft(this.preview)
      this.agentCatalog.receiveRemoved(event.agentId)
      if (hadAccount && this.catalogSent) this.sessions.refreshAgentCache(event.agentId)
      this.emitAgents()
    } else if (!this.remote && event.type === 'agent.options') {
      const entry = event.options
      if (this.agentCatalog.wasRemoved(entry.agentId)) return
      this.options.set(entry.agentId, entry)
      for (const draft of this.drafts.values()) this.refreshDraft(draft, entry)
      if (this.preview?.agent) this.refreshDraft(this.preview, entry)
    } else if (
      this.savedModels &&
      (event.type === 'providers.changed' || event.type === 'agentProviders.changed')
    ) {
      const refresh = (target: Draft) => {
        const id = target.req.agent
        if (isAgentId(id) && (event.type === 'providers.changed' || event.agentId === id))
          this.refreshDraft(target, this.options.get(id))
      }
      for (const draft of this.drafts.values()) refresh(draft)
      if (this.preview?.agent) refresh(this.preview)
    }
    if (event.type === 'session.patches') this.replicas.receivePatchBatch(event.batch)
    if (event.type === 'session.removed' || event.type === 'session.summary') {
      const summary = event.type === 'session.summary' ? event.summary : null
      const key = event.type === 'session.removed' ? event.sessionId : event.summary.id
      if (!this.catalogSent) {
        this.beforeCatalog.set(key, summary)
        return
      }
      if (summary && this.sessions.receiveSummary(summary)) {
        this.services.pruneViewer()
        if (summary.origin === 'subagent') this.subagents.refresh(key)
        return
      }
      this.subagents.forget(key)
      this.services.clearViewerForSession(key)
      if (this.sessions.remove(key)) {
        this.services.pruneViewer()
        this.emit({
          v: 1,
          op: 'service',
          service: 'sessions',
          id: 0,
          token: 0,
          data: { event: 'removed', key },
        })
      } else this.services.pruneViewer()
    }
  }

  processLine(line: string): void {
    if (this.closing) return
    let req: LiveRequest
    try {
      req = parseLiveRequest(line, this.hostPlatform)
    } catch (error) {
      this.emit({ v: 1, op: 'error', error: toSafeErrorCode(error, 'invalid_request') })
      return
    }

    if (this.remote) {
      if (
        req.op === 'service' &&
        (!ALLOWED_REMOTE_SERVICES.has(req.service) ||
          (req.service === 'terminal' && !this.remoteTerminal))
      ) {
        this.emit({
          v: 1,
          op: 'service',
          service: req.service,
          id: req.id,
          token: req.token,
          error: 'operation_restricted',
        })
        return
      }
    }

    if (req.op === 'visibility') {
      this.visible = req.visible
      this.replicas.setWindowVisible(req.visible)
      return
    }
    // Services have independent queues. A slow diff cannot hold up the terminal or Stop.
    if (req.op === 'service') {
      this.services.process(req)
      return
    }
    // A provider log read or a side answer must never hold up the main turn's Stop.
    if (panelRequest(req)) {
      const task = this.panel(req).finally(() => this.panels.delete(task))
      this.panels.add(task)
      return
    }
    // Switching agents on a draft must supersede a slow earlier check immediately.
    if (req.op === 'checkagent') {
      if (!req.preview) this.sends.stopWatching(req.id)
      this.startCheckAgent(req)
      return
    }
    if (req.op === 'open' || (req.op === 'detach' && this.epochs.get(req.id) === req.epoch)) {
      this.sends.stopWatching(req.id)
    }
    // Waiting for a model list or a snapshot must not block another row's Stop.
    const prior = this.pending.get(req.id)
    const task = (prior ?? Promise.resolve())
      .then(() => this.dispatch(req))
      .catch((error: unknown) => {
        if (this.closing) return
        this.emit({
          v: 1,
          op: 'failure',
          id: req.id,
          action: req.op,
          error: toSafeErrorCode(error, fallback[req.op]),
          ...('epoch' in req ? { epoch: req.epoch } : {}),
          ...('token' in req ? { token: req.token } : {}),
          ...('entry' in req &&
          (req.op !== 'choose' || this.replicas.hasPermissionEntry(req.id, req.entry, req.request))
            ? { entry: req.entry }
            : {}),
        })
      })
      .finally(() => {
        if (this.pending.get(req.id) === task) this.pending.delete(req.id)
      })
    // Never let a queued read disguise an earlier prompt or other write.
    if (
      (!prior || this.reads.has(prior)) &&
      (req.op === 'open' || req.op === 'detach' || req.op === 'page')
    )
      this.reads.add(task)
    this.pending.set(req.id, task)
  }

  private project(path: string): string {
    const project = this.projects.get(path)
    if (!project || project.missing) throw new PreviewError('project_unavailable')
    return project.path
  }

  private projectOrScratch(path: string): string | null {
    return path === '' ? null : this.project(path)
  }

  private startCheckAgent(req: AgentCheck): void {
    const { id } = req
    const prior = this.pending.get(id) ?? Promise.resolve()
    const preview = this.preview
    const draft =
      req.accept !== undefined && preview
        ? preview.draft
        : new LiveAgents(this.port, this.agentCatalog, this.hostPlatform, this.savedModels)
    if (req.preview) {
      this.releaseDraft(preview)
      this.preview = { req, draft }
    } else {
      this.services.detachViewer(id)
      this.activeDraftChecks.set(id, req)
      if (req.accept === undefined) this.releaseDraft(this.drafts.get(id))
      if (preview?.req.id === id) this.releaseDraft(preview)
    }
    const current = () =>
      !this.closing && (req.preview ? this.preview?.req : this.activeDraftChecks.get(id)) === req
    const task = prior
      .then(async () => {
        if (!current()) return
        this.sessions.checkRow(id, 'checkagent')
        if (this.bindings.has(id)) throw new PreviewError('invalid_session_id')
        const project = this.projectOrScratch(req.project)
        if (!isAgentId(req.agent)) throw new PreviewError('invalid_request')
        const before = this.options.get(req.agent)
        const cached =
          before && !before.provisional && !this.agentCatalog.needsRetry(req.agent)
            ? before
            : undefined
        let agent: LiveAgent
        if (req.accept !== undefined) {
          if (!preview?.agent || preview.req.id !== id || preview.req.token !== req.accept)
            throw new PreviewError('agent_unavailable')
          if (preview.agent.models.length && req.model === undefined)
            throw new PreviewError('invalid_request')
          // Revalidate identity, project, login and the model against the original choices.
          await draft.validateModelSource(req.agent, project, req.model)
          draft.createParams(req.agent, project, req.model)
          agent = { ...preview.agent, model: req.model, models: draft.modelChoices() }
        } else {
          agent = await draft.check(req.agent, project, { cached, stale: () => !current() })
        }
        if (!current()) return
        this.sessions.checkRow(id, 'checkagent')
        const target: Draft = { req, draft, agent }
        const read = this.watchOptions(target, req.agent, project)
        if (req.preview) {
          this.preview = target
        } else {
          this.releaseDraft(this.drafts.get(id))
          this.drafts.set(id, target)
          this.activeDraftChecks.delete(id)
        }
        this.emit({ v: 1, op: 'agent', id, token: req.token, agent })
        const latest = this.options.get(req.agent)
        if (latest && latest !== before) this.refreshDraft(target, latest)
        // The cached list is already usable while the host checks project defaults.
        if (cached && req.accept === undefined) read()
      })
      .catch((error: unknown) => {
        if (!current()) return
        if (req.preview) this.preview = undefined
        else this.activeDraftChecks.delete(id)
        this.emit({
          v: 1,
          op: 'failure',
          id,
          action: 'checkagent',
          token: req.token,
          error: toSafeErrorCode(error, fallback.checkagent),
        })
      })
      .finally(() => this.checkTasks.delete(task))
    this.checkTasks.add(task)
  }

  private async open(id: number, epoch: number, session: string): Promise<void> {
    if (!this.sessions.canReadThread(session))
      await this.sessions.resolveArchive(session, this.port)
    if (!this.sessions.canReadThread(session)) throw new PreviewError('not_found')
    this.services.detachViewer(id)
    this.sends.stopWatching(id)
    this.sessions.bind(id, session)
    // Task and routine parents arrive via openLinked, after their children were listed.
    // The open request confirms that the desktop has accepted the parent row.
    this.sessions.publishSubagents(session)
    this.bindings.set(id, session)
    if (this.preview?.req.id === id) this.releaseDraft(this.preview)
    this.activeDraftChecks.delete(id)
    this.releaseDraft(this.drafts.get(id))
    if (this.replicas.hasSession(id)) await this.replicas.detach(id)
    this.requestPages.delete(id)
    this.epochs.set(id, epoch)
    try {
      await this.replicas.attachNewSession(id, session, { suppressInitialEmit: true })
      this.replicas.setSuppressEmit(id, false)
    } catch (error) {
      this.epochs.delete(id)
      await this.replicas.detach(id)
      throw error
    }
  }

  private async panel(req: PanelRequest): Promise<void> {
    const { id } = req
    const epoch = this.epochs.get(id)
    const sessionId = this.replicas.sessionIdOf(id)
    if (epoch === undefined || !sessionId || !this.sessions.has(sessionId)) {
      this.emit({
        v: 1,
        op: 'failure',
        action: req.op,
        error: 'session_not_started',
        id,
        ...('token' in req ? { token: req.token } : {}),
      })
      return
    }
    const current = () =>
      !this.closing && this.epochs.get(id) === epoch && this.sessions.has(sessionId)
    const header = { v: 1, id, epoch } as const
    try {
      this.sessions.checkRow(id, req.op)
      if (req.op === 'context') {
        const result = await this.replicas.readContext(id)
        if (current() && result !== 'ignored')
          this.emit({ ...header, op: 'context', failed: result === 'failed' })
      } else if (req.op === 'requests') {
        let pages = this.requestPages.get(id)
        if (!pages) {
          pages = new LiveRequestPages()
          this.requestPages.set(id, pages)
        }
        const page = await pages.read(this.port, sessionId, req, this.replicas.requestContext(id))
        if (current()) this.emit({ ...header, op: 'requests', token: req.token, page })
      } else if (req.op === 'threadmedia') {
        const summary = this.sessions.get(sessionId)
        const result = await readThreadMedia({
          port: this.port,
          sessionId,
          projectPath: summary?.worktree
            ? sessionWorkspaceFolder(summary, this.hostPlatform)
            : (this.replicas.sessionProjectPath(id) ?? summary?.projectPath ?? null),
          remote: this.remote,
          source: req.source,
          mediaGrants: this.mediaGrants,
          findEntry: (entryId) => this.replicas.findEntry(id, entryId),
        })
        if (current()) this.emit({ ...header, op: 'threadmedia', token: req.token, result })
      } else {
        const ok = await this.replicas.sideCommand(req, () => !current())
        if (current() && ok !== null) this.emit({ ...header, op: 'sideack', token: req.token, ok })
      }
    } catch {
      if (!current()) return
      if (req.op === 'context') this.emit({ ...header, op: 'context', failed: true })
      else if (req.op === 'requests')
        this.emit({ ...header, op: 'requests', token: req.token, page: null })
      else if (req.op === 'threadmedia')
        this.emit({ ...header, op: 'threadmedia', token: req.token, result: { status: 'failed' } })
      else this.emit({ ...header, op: 'sideack', token: req.token, ok: false })
    }
  }

  private async dispatch(req: Exclude<Command, { op: 'checkagent' }>): Promise<void> {
    if (this.closing) return
    const { id } = req
    const unarchive = (req.op === 'prompt' || req.op === 'queue') && req.unarchive === true
    this.sessions.checkRow(id, req.op, unarchive)
    const checkSubagent = () => {
      const key = this.bindings.get(id)
      if (
        key &&
        this.sessions.get(key)?.origin === 'subagent' &&
        !this.replicas.subagentAllows(id, key, req.op === 'cancel')
      ) {
        throw new PreviewError('operation_restricted')
      }
    }
    switch (req.op) {
      case 'addproject': {
        if (this.remote) {
          const project = this.projects.track(
            await this.port.request('projects.add', { path: req.path }),
          )
          this.emit({ v: 1, op: 'project', id, project: liveProject(project) })
          return
        }
        const path = await realpath(req.path)
        if (!(await stat(path)).isDirectory()) throw new PreviewError('invalid_path')
        const project = this.projects.track(await this.port.request('projects.add', { path }))
        this.emit({ v: 1, op: 'project', id, project: liveProject(project) })
        return
      }
      case 'create': {
        if (this.bindings.has(id)) throw new PreviewError('invalid_session_id')
        if (this.activeDraftChecks.has(id)) throw new PreviewError('agent_unavailable')
        const draft = this.drafts.get(id)?.draft
        if (!draft) throw new PreviewError('agent_unavailable')
        const project = this.projectOrScratch(req.project)
        const options = draft.createParams(req.agent, project, req.model, req.mode)
        const preparedTarget = {
          agentId: options.agentId,
          projectPath: options.projectPath,
          worktree: req.worktree,
        }
        const native = this.sessions.preparedSource()?.nativeOptions(preparedTarget)
        const creationOptions = native
          ? {
              ...options,
              options: { ...native.optionOverrides, ...options.options },
              ...(native.explicitOfficial
                ? { provider: null }
                : native.provider && { provider: native.provider }),
            }
          : options
        let claimedPreparedId: string | null = null
        let finishCreation: (() => void) | undefined
        const creation = this.sends.send(
          'sessions.create',
          req,
          () => this.project(req.project),
          SESSION_CREATE_SCOPE,
          [creationOptions, req.worktree],
          () =>
            !this.closing &&
            this.drafts.get(id)?.draft === draft &&
            !this.activeDraftChecks.has(id),
          async (prompt) => {
            await draft.validateModelSource(req.agent, project, req.model)
            if (this.closing) throw new PreviewError('session_closed')
            if (this.drafts.get(id)?.draft !== draft || this.activeDraftChecks.has(id))
              throw new PreviewError('agent_unavailable')
            this.agentCatalog.assertUsable(options.agentId)
            if (this.sessions.preparedSource()?.nativeOptions(preparedTarget) !== native)
              throw new PreviewError('conflict')
            finishCreation = this.sessions.beginCreation()
            claimedPreparedId = claimPreparedIdForCreate(
              this.sessions.preparedSource(),
              preparedTarget,
            )
            return attachPreparedId(
              {
                ...creationOptions,
                prompt,
                ...(req.worktree ? { worktree: req.worktree } : {}),
              },
              claimedPreparedId,
            )
          },
        )
        let session: SessionSummary
        try {
          session = await creation
          await settlePreparedAfterCreate(
            this.sessions.preparedSource(),
            preparedTarget,
            session.id,
            claimedPreparedId,
          )
          const summary = this.sessions.track(session)
          this.services.detachViewer(id)
          if (this.preview?.req.id === id) this.releaseDraft(this.preview)
          this.activeDraftChecks.delete(id)
          this.releaseDraft(this.drafts.get(id))
          this.emit({ v: 1, op: 'created', id, session: summary })
        } catch (error) {
          await settlePreparedAfterCreate(
            this.sessions.preparedSource(),
            preparedTarget,
            null,
            claimedPreparedId,
          )
          if (
            req.worktree &&
            'path' in req.worktree &&
            error instanceof Error &&
            error.name === 'PortRequestError' &&
            'code' in error &&
            (error as { code?: unknown }).code === 'conflict'
          ) {
            throw new PreviewError('conflict')
          }
          throw error
        } finally {
          finishCreation?.()
        }
        // Creation accepted the prompt. A failed subscription can only be
        // recovered by opening this session, never by repeating the prompt.
        try {
          await this.open(id, req.epoch, session.id)
        } catch (error) {
          this.emit({
            v: 1,
            op: 'failure',
            action: 'open',
            id,
            epoch: req.epoch,
            error: toSafeErrorCode(error, 'watch_failed'),
          })
        }
        return
      }
      case 'open':
        return this.open(id, req.epoch, req.session)
      case 'retry':
        checkSubagent()
        if (this.epochs.get(id) !== req.epoch || !this.replicas.canRetry(id))
          throw new PreviewError('retry_failed')
        return this.port.request('sessions.retry', { sessionId: this.bindings.get(id)! })
      case 'detach':
        if (this.epochs.get(id) === req.epoch) {
          this.services.detachViewer(id)
          this.sends.stopWatching(id)
          this.requestPages.delete(id)
          this.epochs.delete(id)
          await this.replicas.detach(id)
        }
        return
    }

    const sessionId = this.replicas.sessionIdOf(id)
    if (!sessionId || !this.epochs.has(id)) throw new PreviewError('session_not_started')
    if (req.op !== 'choose' && req.op !== 'page') checkSubagent()
    const sendEpoch = this.epochs.get(id)
    const currentSend = () =>
      !this.closing && this.epochs.get(id) === sendEpoch && this.bindings.get(id) === sessionId
    const checkSendTarget = () => {
      checkSubagent()
      if (!currentSend()) {
        throw new PreviewError('session_closed')
      }
      this.sessions.checkRow(id, req.op, unarchive)
      const session = this.sessions.get(sessionId)
      if (!session || (session.archivedAt != null && !unarchive))
        throw new PreviewError('session_closed')
      return session
    }
    const attachmentProject = () => {
      return this.project(checkSendTarget().projectPath)
    }
    const restore =
      unarchive && this.sessions.get(sessionId)?.archivedAt != null
        ? async (current: () => boolean) => {
            await this.services.restoreForSend(id, sessionId, current)
            if (checkSendTarget().archivedAt != null) throw new PreviewError('session_closed')
          }
        : undefined
    switch (req.op) {
      case 'prompt':
        await this.sends.send(
          'sessions.prompt',
          req,
          attachmentProject,
          sessionId,
          {},
          currentSend,
          (content) => {
            checkSendTarget()
            return { sessionId, content, ...(unarchive && { unarchive }) }
          },
          restore,
        )
        this.emit({ v: 1, op: 'accepted', id })
        return
      case 'choose': {
        const epoch = this.epochs.get(id)
        if (epoch === undefined || this.boundSession(id) !== sessionId) {
          throw new PreviewError('session_closed')
        }
        return this.replicas.respondPermission(
          id,
          req.entry,
          req,
          () =>
            !this.closing &&
            !this.remote &&
            this.epochs.get(id) === epoch &&
            this.boundSession(id) === sessionId,
        )
      }
      case 'cancel':
        return this.port.request('sessions.cancel', { sessionId })
      case 'page':
        return this.replicas.loadOlderPage(id)
      case 'queue': {
        const { itemId } = await this.sends.send(
          'sessions.queue',
          req,
          attachmentProject,
          sessionId,
          { now: req.now, quickReply: req.quickReply },
          currentSend,
          (content) => {
            checkSendTarget()
            return { sessionId, content, ...(unarchive && { unarchive }) }
          },
          restore,
        )
        this.emit({
          v: 1,
          op: 'queued',
          id,
          token: req.token,
          ...(itemId !== null && { entry: itemId }),
        })
        if (req.now && itemId !== null) {
          try {
            // A model or provider switch may have arrived while attachments were uploading.
            const active = this.replicas.activeOptions(id)
            if (
              active?.id !== sessionId ||
              active.status !== 'running' ||
              active.heldOutside ||
              active.switchingProvider ||
              active.config.some((option) => option.category === 'model' && option.pending)
            ) {
              throw new PreviewError('sendnow_failed')
            }
            // A composer shortcut may steer, but only the explicit queue action may stop a turn.
            await this.port.request('sessions.steer', {
              sessionId,
              itemId,
              ...(req.quickReply && { quickReply: true as const }),
            })
          } catch (error) {
            this.emit({
              v: 1,
              op: 'failure',
              id,
              action: 'sendnow',
              error: toSafeErrorCode(error, 'sendnow_failed'),
            })
          }
        }
        return
      }
      case 'unqueue':
        // The host's removal window owns cleanup of the old attachment copies.
        // Editing resubmits the local selection, never a retained attachment id.
        await this.port.request('sessions.unqueue', {
          sessionId,
          itemId: req.entry,
          holdForUndo: true,
        })
        this.emit({ v: 1, op: 'removed', id, entry: req.entry })
        return
      case 'sendnow':
        return this.port.request('sessions.sendNow', { sessionId, itemId: req.entry })
      case 'resume':
        return this.port.request('sessions.resumeQueue', { sessionId })
    }
  }

  async drain(): Promise<void> {
    await Promise.all([
      ...this.pending.values(),
      ...this.checkTasks,
      ...this.panels,
      this.services.drain(),
    ])
  }

  async close(): Promise<void> {
    this.closing = true
    this.sends.close()
    this.subagents.close()
    for (const unsub of this.unsubAgentOrder.splice(0)) {
      try {
        unsub()
      } catch {
        // Ignore cleanup listener errors during shutdown.
      }
    }
    this.releaseDraft(this.preview)
    for (const draft of this.drafts.values()) this.releaseDraft(draft)
    if (this.remote) {
      // Remote workspaces fence ordinary in-flight RPCs on teardown; run service and
      // replica unwatch cleanups immediately instead of blocking behind stalled prompts.
      const results = await Promise.allSettled([this.services.close(), this.replicas.close()])
      const failed = results.find(
        (result): result is PromiseRejectedResult => result.status === 'rejected',
      )
      if (failed) throw failed.reason
      return
    }
    try {
      await Promise.all([...this.pending.values(), ...this.checkTasks, this.services.close()])
    } finally {
      await this.replicas.close()
    }
  }
}
