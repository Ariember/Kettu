// Only the live desktop owns a PTY. xterm parses the stream here, without a DOM,
// so neither VT control sequences nor a growing scrollback cross the UI pipe.
import process from 'node:process'
import type { Terminal } from '@xterm/xterm'
import type { HostEvent } from '@shared/agent-host'
import type { Platform } from '@shared/platform'
import {
  MAX_SESSION_AGENT_TERMINALS,
  MAX_TOTAL_AGENT_TERMINALS,
  type AgentTerminal,
  type TerminalCall,
  type TerminalCallAnswer,
} from '@shared/terminal-agent'
import { terminalName, type TerminalInfo } from '@shared/terminal-host'
import { version } from '../../../package.json'
import { ProjectRegistry } from '../../../src/terminal-host/projects'
import type { PtySpawn, TerminalManager } from '../../../src/terminal-host/terminals'
import type { ServiceContext } from './live-services'
import { resolveTerminalSignIn } from './live-agent-signin'
import {
  agentFailure,
  extractReplyBlockCommand,
  isAgentOwnedInfo,
  isAgentTabIdle,
  isCommandLanguage,
  isTranscriptLanguage,
  normalizeReplyCommand,
  parseRunReplyRequest,
  PendingReplyRegistry,
  selectEvictionVictims,
  selectReusableAgentTab,
  validateAgentRunCall,
  validateScriptCommand,
  validateTerminalCallShape,
} from './live-terminal-agent'
import {
  activeWorkspaceOf,
  checkTerminalFields,
  displayTerminalScreen,
  invalidTerminalRequest,
  loadTerminalScreenFactory,
  localTerminalSummary,
  parseScrollLines,
  parseSearchParams,
  parseTerminalId,
  parseTerminalInput,
  parseTerminalSize,
  redactTerminalText,
  runTerminalSearch,
  type TabSearch,
  type TerminalTabSummary,
} from './live-terminal-screen'
import { PreviewError, toSafeErrorCode } from './protocol'

export { extractReplyBlockCommand, isCommandLanguage, isTranscriptLanguage, normalizeReplyCommand }

export type TerminalServiceContext = ServiceContext & {
  terminalRow?(sessionId: string): number | undefined
  replyCommand?(id: number, anchor: string, command: string): boolean
}

interface Scope {
  id: number
  workspace: string
  baseProject: string
  session: string | null
  abort?: () => void
}

interface Tab extends Scope {
  info: TerminalInfo
  manager: TerminalManager
  screen: Terminal
  timer?: NodeJS.Timeout
  search?: TabSearch
  detached: boolean
  restarting: boolean
  restartScope?: Scope
  lastUsedAt: number
  lastOutputAt: number
  commandTypedAt: number | null
  commandCompleted: boolean
  activeWaiters: number
  replaying: boolean
}

const PORT = 'gpui'
const CTRL_C = '\x03'
const AGENT_TERMINAL_COLS = 100
const AGENT_TERMINAL_ROWS = 24

function shellEnvironment(): NodeJS.ProcessEnv {
  // Keep PATH, HOME and native shell discovery, without giving the PTY any
  // credential variables of the process that hosts the local agents.
  return Object.fromEntries(
    Object.entries(process.env).filter(
      ([key, value]) =>
        !/(?:api[_-]?key|secret|token|password|passwd|credential|private[_-]?key|access[_-]?key|authorization)/i.test(
          key,
        ) &&
        value !== undefined &&
        redactTerminalText(value) === value,
    ),
  )
}

function summary({ info, screen }: Tab): TerminalTabSummary {
  return localTerminalSummary(info, screen)
}

export class TerminalService {
  private readonly tabs = new Map<string, Tab>()
  private readonly opening = new Set<Scope>()
  private readonly stopping = new Set<Promise<void>>()
  private readonly pendingReplies = new PendingReplyRegistry()
  private agentRunTail: Promise<void> = Promise.resolve()
  private lastDetachedBusy = 0
  private closed = false

  protected maxSessionAgentTerminals = MAX_SESSION_AGENT_TERMINALS
  protected maxTotalAgentTerminals = MAX_TOTAL_AGENT_TERMINALS

  constructor(
    private readonly ctx: TerminalServiceContext,
    private readonly shellPath: () => string | null = () => null,
  ) {}

  protected async loadPty(): Promise<PtySpawn> {
    const { loadNodePty } = await import('../../../src/terminal-host/pty-loader')
    return loadNodePty(this.platform())
  }

  protected now(): number {
    return Date.now()
  }

  protected platform(): Platform {
    return process.platform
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

  private resolveBoundRow(sessionId: string): number | undefined {
    if (this.closed || typeof this.ctx.terminalRow !== 'function') return undefined
    let rowId: number | undefined
    try {
      rowId = this.ctx.terminalRow(sessionId)
    } catch {
      return undefined
    }
    if (typeof rowId !== 'number' || !Number.isSafeInteger(rowId) || rowId < 0) {
      return undefined
    }
    try {
      if (this.session(rowId) !== sessionId) return undefined
    } catch {
      return undefined
    }
    return rowId
  }

  private resolveAgentWorkspace(rowId: number, folder: string): string | undefined {
    try {
      return this.ctx.workspace(rowId, folder)
    } catch {
      return undefined
    }
  }

  private findBoundAgentTab(
    rowId: number,
    sessionId: string,
    terminalId: string,
    expectedWorkspace?: string,
  ): Tab | undefined {
    const tab = this.tabs.get(terminalId)
    if (
      !tab ||
      tab.detached ||
      tab.id !== rowId ||
      tab.session !== sessionId ||
      !this.matchesWorkspace(rowId, tab.workspace)
    ) {
      return undefined
    }
    if (expectedWorkspace !== undefined && tab.workspace !== expectedWorkspace) {
      return undefined
    }
    return tab
  }

  private isDetachedDraft(tab: Tab): boolean {
    return tab.session === null && (tab.detached || !this.matchesWorkspace(tab.id, tab.workspace))
  }

  private countDetachedBusy(): number {
    let busy = 0
    for (const tab of this.tabs.values()) {
      if (tab.info.exitCode === null && tab.info.busy && this.isDetachedDraft(tab)) {
        busy++
      }
    }
    return busy
  }

  private syncDetachedBusy(): void {
    if (this.closed) return
    const busyCount = this.countDetachedBusy()
    if (busyCount === this.lastDetachedBusy) return
    this.lastDetachedBusy = busyCount
    this.ctx.emit(0, { action: 'background', busyCount })
  }

  protected onTabInfo(info: TerminalInfo): void {
    const tab = this.tabs.get(info.id)
    if (!tab) return
    const wasBusy = tab.info.busy
    tab.info = info
    if ((wasBusy && !info.busy) || info.exitCode !== null) {
      tab.commandCompleted = true
    }
    if (info.exitCode !== null && this.isDetachedDraft(tab)) {
      this.stop(tab)
      return
    }
    this.syncDetachedBusy()
    this.schedule(tab)
  }

  private onTabRemoved(id: string): void {
    const tab = this.tabs.get(id)
    if (!tab) return
    this.tabs.delete(id)
    clearTimeout(tab.timer)
    tab.timer = undefined
    tab.screen.dispose()
    tab.manager.dispose()
    this.syncDetachedBusy()
    if (
      !this.closed &&
      !tab.detached &&
      this.session(tab.id) === tab.session &&
      this.matchesWorkspace(tab.id, tab.workspace)
    ) {
      this.ctx.emit(tab.id, {
        action: 'removed',
        project: tab.workspace,
        session: tab.session,
        terminal: id,
      })
    }
  }

  private schedule(tab: Tab): void {
    if (tab.timer || this.closed) return
    tab.timer = setTimeout(() => {
      tab.timer = undefined
      if (
        this.closed ||
        this.tabs.get(tab.info.id) !== tab ||
        tab.detached ||
        this.session(tab.id) !== tab.session ||
        !this.matchesWorkspace(tab.id, tab.workspace)
      )
        return
      this.ctx.emit(tab.id, {
        action: 'screen',
        project: tab.workspace,
        session: tab.session,
        ...summary(tab),
        ...displayTerminalScreen(tab.screen, tab.search),
      })
    }, 16)
  }

  private stop(tab: Tab): void {
    this.tabs.delete(tab.info.id)
    clearTimeout(tab.timer)
    tab.timer = undefined
    tab.screen.dispose()
    try {
      tab.manager.kill(tab.info.id)
    } catch {
      // Terminal may already be gone inside TerminalManager.
    }
    tab.manager.dispose()
    this.syncDetachedBusy()
  }

  private wireDsrResponder(tab: Tab): void {
    // Reply to terminal status queries (notably PSReadLine's cursor probe).
    tab.screen.onData((reply) => {
      if (
        !tab.replaying &&
        this.tabs.get(tab.info.id) === tab &&
        tab.info.exitCode === null &&
        tab.info.control.kind !== 'agent' &&
        reply.startsWith('\x1b[') &&
        /^[?>\d;]+[Rcn]$/.test(reply.slice(2))
      ) {
        tab.manager.input(tab.info.id, reply)
      }
    })
  }

  private async verifySessionSummary(
    sessionId: string,
    workspace: string,
  ): Promise<{ baseProject: string } | null> {
    const result = await this.ctx.port.request('sessions.summary', { sessionId })
    const summaryRow = result?.summary ?? null
    if (
      !summaryRow ||
      summaryRow.id !== sessionId ||
      activeWorkspaceOf(summaryRow, this.platform()) !== workspace
    ) {
      return null
    }
    return { baseProject: summaryRow.projectPath || workspace }
  }

  private async buildTabManager(
    scope: Scope,
    dimensions: { cols: number; rows: number },
  ): Promise<{
    screen: Terminal
    manager: TerminalManager
    bindTab: (tab: Tab) => void
    latestInfo: () => TerminalInfo | null
  }> {
    const platform = this.platform()
    const [createScreen, { TerminalManager }, { killWindowsProcessTree }] = await Promise.all([
      loadTerminalScreenFactory(),
      import('../../../src/terminal-host/terminals'),
      import('../../../src/terminal-host/windows-kill'),
    ])
    if (this.closed || !this.opening.has(scope)) throw new PreviewError('session_closed')
    const projects = new ProjectRegistry(platform)
    projects.set([scope.workspace])
    const screen = createScreen(dimensions.cols, dimensions.rows)
    // Each manager has exactly one registered root. An in-flight create for
    // another project cannot change its project registry or inherit its port.
    let createdTab: Tab | undefined
    let lastInfo: TerminalInfo | null = null
    let readTtyModesPromise:
      Promise<typeof import('../../../src/terminal-host/password').readTtyModes> | undefined
    const manager = new TerminalManager({
      platform,
      appVersion: version,
      env: shellEnvironment(),
      projects,
      now: () => this.now(),
      loadPty: async () => {
        const spawn = await this.loadPty()
        const activeScope = createdTab ? createdTab.restartScope : scope
        if (this.closed || !activeScope || !this.opening.has(activeScope)) {
          throw new PreviewError('session_closed')
        }
        return spawn
      },
      killWindowsTree: (pid) => {
        const task = killWindowsProcessTree(pid)
        this.stopping.add(task)
        return task.finally(() => this.stopping.delete(task))
      },
      ...(platform !== 'win32'
        ? {
            ttyModes: async (pty) => {
              if (!pty.ptsName) return null
              readTtyModesPromise ??= import('../../../src/terminal-host/password').then(
                (mod) => mod.readTtyModes,
              )
              const readTtyModes = await readTtyModesPromise
              return readTtyModes(platform, pty.ptsName)
            },
          }
        : {}),
      sink: {
        data: (id, data) => {
          screen.write(data, () => {
            const tab = this.tabs.get(id)
            if (!tab) return
            tab.lastOutputAt = this.now()
            if (tab.search) tab.search.dirty = true
            manager.ack(PORT, id, data.length)
            this.schedule(tab)
          })
        },
        info: (info) => {
          lastInfo = info
          this.onTabInfo(info)
        },
        // This local port stays attached until it is explicitly destroyed.
        replay: () => {},
        removed: (id) => {
          this.onTabRemoved(id)
        },
      },
    })
    manager.setShellPath(this.shellPath())
    return {
      screen,
      manager,
      bindTab: (tab: Tab) => {
        createdTab = tab
      },
      latestInfo: () => lastInfo,
    }
  }

  private async create(
    scope: Scope,
    dimensions: { cols: number; rows: number },
    signIn?: unknown,
  ): Promise<Tab> {
    const { screen, manager, bindTab } = await this.buildTabManager(scope, dimensions)
    try {
      const command =
        signIn === undefined ? null : await resolveTerminalSignIn(this.ctx.port, signIn)
      if (command !== null) {
        if (
          this.closed ||
          !this.opening.has(scope) ||
          this.session(scope.id) !== scope.session ||
          !this.matchesWorkspace(scope.id, scope.workspace) ||
          redactTerminalText(command) !== command
        )
          throw new PreviewError('operation_restricted')
        manager.setAuthCommands([command])
      }
      const info = await manager.create(PORT, {
        projectPath: scope.workspace,
        ...dimensions,
        ...(command !== null ? { command: { text: command, run: true } } : {}),
        ...(scope.session === null ? {} : { sessionId: scope.session }),
      })
      if (
        this.closed ||
        !this.opening.has(scope) ||
        this.session(scope.id) !== scope.session ||
        !this.matchesWorkspace(scope.id, scope.workspace)
      )
        throw new PreviewError('session_closed')
      const now = this.now()
      const tab: Tab = {
        ...scope,
        screen,
        manager,
        info,
        detached: false,
        restarting: false,
        lastUsedAt: now,
        lastOutputAt: now,
        commandTypedAt: null,
        commandCompleted: false,
        activeWaiters: 0,
        replaying: false,
      }
      bindTab(tab)
      this.tabs.set(info.id, tab)
      this.wireDsrResponder(tab)
      this.schedule(tab)
      return tab
    } catch {
      screen.dispose()
      manager.dispose()
      if (this.closed || !this.opening.has(scope)) throw new PreviewError('session_closed')
      throw new PreviewError('create_failed')
    }
  }

  private async openAgentTab(
    scope: Scope,
    call: Extract<TerminalCall, { kind: 'run' | 'reply' | 'script' }>,
    options: { emitOpened: boolean },
  ): Promise<TerminalCallAnswer> {
    this.opening.add(scope)
    let screen: Terminal | undefined
    let manager: TerminalManager | undefined
    try {
      const built = await this.buildTabManager(scope, {
        cols: AGENT_TERMINAL_COLS,
        rows: AGENT_TERMINAL_ROWS,
      })
      screen = built.screen
      manager = built.manager
      scope.abort = () => {
        const id = built.latestInfo()?.id
        if (id) {
          try {
            manager?.kill(id)
          } catch {
            // Ignore if already removed.
          }
        }
        manager?.dispose()
      }
      const answer = await manager.agentCall(call)
      if ('error' in answer || answer.result.kind !== 'terminal') {
        screen.dispose()
        manager.dispose()
        return answer
      }
      const terminalId = answer.result.terminal.id
      const info = built.latestInfo()
      if (
        this.closed ||
        !this.opening.has(scope) ||
        this.resolveBoundRow(call.sessionId) !== scope.id ||
        !this.matchesWorkspace(scope.id, scope.workspace) ||
        !info ||
        info.id !== terminalId
      ) {
        try {
          manager.kill(terminalId)
        } catch {
          // Ignore if already stopped.
        }
        screen.dispose()
        manager.dispose()
        return agentFailure('not_found', 'Session is no longer active')
      }
      const now = this.now()
      const tab: Tab = {
        ...scope,
        screen,
        manager,
        info,
        detached: false,
        restarting: false,
        lastUsedAt: now,
        lastOutputAt: now,
        commandTypedAt: now,
        commandCompleted: info.exitCode !== null,
        activeWaiters: 0,
        replaying: false,
      }
      built.bindTab(tab)
      this.tabs.set(info.id, tab)
      this.wireDsrResponder(tab)
      // Attach after registering tab so replay snapshot and subsequent sink.data chunks
      // stay strictly ordered, with replay unacked and streamed data acked per flow control.
      const { replay } = manager.attach(PORT, info.id)
      if (replay.length > 0) {
        tab.replaying = true
        const targetScreen = screen
        targetScreen.write(replay, () => {
          tab.replaying = false
          if (this.tabs.get(info.id) !== tab) return
          if (tab.search) tab.search.dirty = true
          this.schedule(tab)
        })
      }
      if (options.emitOpened) {
        this.ctx.emit(scope.id, {
          action: 'opened',
          project: scope.workspace,
          session: scope.session,
          tab: summary(tab),
        })
      }
      this.schedule(tab)
      return answer
    } catch {
      screen?.dispose()
      manager?.dispose()
      if (this.closed || !this.opening.has(scope)) {
        return agentFailure('unavailable', 'Session is closed')
      }
      return agentFailure('failed', 'Could not start terminal')
    } finally {
      this.opening.delete(scope)
      scope.abort = undefined
    }
  }

  private evictAgentTabs(
    candidates: readonly Tab[],
    needed: number,
    preferKeepSessionId: string,
    now: number,
  ): number {
    const victims = selectEvictionVictims(
      candidates,
      needed,
      preferKeepSessionId,
      now,
      this.platform(),
    )
    let evicted = 0
    for (const victim of victims) {
      if (this.tabs.get(victim.info.id) !== victim) continue
      const visible =
        !this.closed &&
        !victim.detached &&
        this.session(victim.id) === victim.session &&
        this.matchesWorkspace(victim.id, victim.workspace)
      this.stop(victim)
      if (visible) {
        this.ctx.emit(victim.id, {
          action: 'removed',
          project: victim.workspace,
          session: victim.session,
          terminal: victim.info.id,
        })
      }
      evicted += 1
    }
    return evicted
  }

  private async runNewOrReusedAgentCommand(
    call: Extract<TerminalCall, { kind: 'run' }>,
    name: string | null,
  ): Promise<TerminalCallAnswer> {
    if (this.closed) return agentFailure('unavailable', 'Terminal service is closed')
    const rowId = this.resolveBoundRow(call.sessionId)
    if (rowId === undefined) return agentFailure('not_found', 'Session is not bound')
    const workspace = this.resolveAgentWorkspace(rowId, call.folder)
    if (workspace === undefined) return agentFailure('restricted', 'Workspace mismatch')

    const scope: Scope = { id: rowId, workspace, baseProject: workspace, session: call.sessionId }
    this.opening.add(scope)
    try {
      const verified = await this.verifySessionSummary(call.sessionId, workspace)
      if (!verified) return agentFailure('restricted', 'Workspace mismatch')
      scope.baseProject = verified.baseProject
      if (
        this.closed ||
        !this.opening.has(scope) ||
        this.resolveBoundRow(call.sessionId) !== rowId ||
        !this.matchesWorkspace(rowId, workspace)
      ) {
        return agentFailure('not_found', 'Session is no longer active')
      }
    } catch {
      return agentFailure('failed', 'Could not verify session')
    } finally {
      this.opening.delete(scope)
    }

    const now = this.now()
    const platform = this.platform()
    const allAgents = [...this.tabs.values()].filter((tab) => isAgentOwnedInfo(tab.info))
    const sessionAgents = allAgents.filter(
      (tab) => !tab.detached && tab.session === call.sessionId && tab.id === rowId,
    )

    for (const candidate of sessionAgents) {
      if (
        candidate.info.control.kind === 'agent' &&
        !candidate.info.control.acting &&
        isAgentTabIdle(candidate, now, { forReuse: false, platform })
      ) {
        candidate.manager.turnEnded(call.sessionId)
      }
    }

    const reusable = selectReusableAgentTab(sessionAgents, workspace, name, now, platform)
    if (reusable && this.tabs.get(reusable.info.id) === reusable) {
      if (name === null && reusable.info.namedBy === 'agent') {
        await reusable.manager.agentCall({
          kind: 'rename',
          sessionId: call.sessionId,
          terminalId: reusable.info.id,
          name: '',
          asked: true,
        })
      }
      if (
        this.closed ||
        this.tabs.get(reusable.info.id) !== reusable ||
        this.resolveBoundRow(call.sessionId) !== rowId ||
        !this.matchesWorkspace(rowId, workspace)
      ) {
        return agentFailure('not_found', 'Session is no longer active')
      }
      const reused = await reusable.manager.agentCall({
        ...call,
        folder: workspace,
        terminalId: reusable.info.id,
      })
      if ('result' in reused && reused.result.kind === 'terminal') {
        const ts = this.now()
        reusable.lastUsedAt = ts
        reusable.commandTypedAt = ts
        reusable.commandCompleted = false
        this.schedule(reusable)
        return reused
      }
      if ('result' in reused) return reused
      // If candidate raced into busy/exited before reuse, fall through to limit/eviction/create.
    }

    const liveSessionAgents = [...this.tabs.values()].filter(
      (tab) =>
        isAgentOwnedInfo(tab.info) &&
        !tab.detached &&
        tab.session === call.sessionId &&
        tab.id === rowId,
    )
    const maxSession = this.maxSessionAgentTerminals
    if (liveSessionAgents.length >= maxSession) {
      const evicted = this.evictAgentTabs(
        liveSessionAgents,
        liveSessionAgents.length - maxSession + 1,
        call.sessionId,
        this.now(),
      )
      if (liveSessionAgents.length - evicted >= maxSession) {
        return agentFailure(
          'failed',
          `This session already has ${maxSession} active agent terminals. Reuse an existing terminal with terminalId or close an unneeded one with terminal_stop (close: true) first.`,
        )
      }
    }

    const liveAllAgents = [...this.tabs.values()].filter((tab) => isAgentOwnedInfo(tab.info))
    const maxTotal = this.maxTotalAgentTerminals
    if (liveAllAgents.length >= maxTotal) {
      const evicted = this.evictAgentTabs(
        liveAllAgents,
        liveAllAgents.length - maxTotal + 1,
        call.sessionId,
        this.now(),
      )
      if (liveAllAgents.length - evicted >= maxTotal) {
        return agentFailure(
          'failed',
          `Kettu already has ${maxTotal} active agent terminals across sessions. Close an unneeded terminal with terminal_stop (close: true) before opening another.`,
        )
      }
    }

    return await this.openAgentTab(scope, { ...call, folder: workspace }, { emitOpened: true })
  }

  /**
   * Trusted local `host:terminal-call` entrypoint wired by LiveServices / host control channel.
   * Never exposed to UI JSON requests or remote workspaces.
   */
  async agentCall(call: TerminalCall): Promise<TerminalCallAnswer> {
    if (this.closed) {
      return agentFailure('unavailable', 'Terminal service is closed')
    }
    if (!validateTerminalCallShape(call)) {
      return agentFailure('failed', 'Invalid terminal call')
    }
    try {
      const rowId = this.resolveBoundRow(call.sessionId)
      if (rowId === undefined) {
        return agentFailure('not_found', 'Session is not bound')
      }

      switch (call.kind) {
        case 'list': {
          const matching = [...this.tabs.values()]
            .filter(
              (tab) =>
                !tab.detached &&
                tab.id === rowId &&
                tab.session === call.sessionId &&
                this.matchesWorkspace(rowId, tab.workspace),
            )
            .sort((a, b) => a.info.createdAt - b.info.createdAt)
          const terminals: AgentTerminal[] = []
          for (const tab of matching) {
            const answer = await tab.manager.agentCall({ kind: 'list', sessionId: call.sessionId })
            if ('result' in answer && answer.result.kind === 'list') {
              terminals.push(...answer.result.terminals)
            }
          }
          return { result: { kind: 'list', terminals } }
        }

        case 'allow':
        case 'asking':
        case 'rename':
        case 'read':
        case 'wait':
        case 'input':
        case 'stop': {
          const tab = this.findBoundAgentTab(rowId, call.sessionId, call.terminalId)
          if (!tab) return agentFailure('not_found', 'Terminal not found')
          const now = this.now()
          tab.lastUsedAt = now
          if (call.kind === 'input' && call.enter) {
            tab.commandTypedAt = now
            tab.commandCompleted = false
          }
          if (call.kind === 'wait') tab.activeWaiters += 1
          try {
            const answer = await tab.manager.agentCall(call)
            if (
              call.kind === 'wait' &&
              'result' in answer &&
              answer.result.kind === 'output' &&
              (answer.result.reason === 'ended' || answer.result.reason === 'idle')
            ) {
              tab.commandCompleted = true
            }
            return answer
          } finally {
            if (call.kind === 'wait') tab.activeWaiters = Math.max(0, tab.activeWaiters - 1)
          }
        }

        case 'run': {
          const parsed = validateAgentRunCall(call)
          if ('error' in parsed) return parsed.error
          const workspace = this.resolveAgentWorkspace(rowId, call.folder)
          if (workspace === undefined) return agentFailure('restricted', 'Workspace mismatch')

          if (call.terminalId !== undefined) {
            const scope: Scope = {
              id: rowId,
              workspace,
              baseProject: workspace,
              session: call.sessionId,
            }
            this.opening.add(scope)
            try {
              const verified = await this.verifySessionSummary(call.sessionId, workspace)
              if (!verified) return agentFailure('restricted', 'Workspace mismatch')
              if (
                this.closed ||
                !this.opening.has(scope) ||
                this.resolveBoundRow(call.sessionId) !== rowId ||
                !this.matchesWorkspace(rowId, workspace)
              ) {
                return agentFailure('not_found', 'Session is no longer active')
              }
            } finally {
              this.opening.delete(scope)
            }
            const tab = this.findBoundAgentTab(rowId, call.sessionId, call.terminalId, workspace)
            if (!tab) return agentFailure('not_found', 'Terminal not found')
            const answer = await tab.manager.agentCall({ ...call, folder: workspace })
            if ('result' in answer && answer.result.kind === 'terminal') {
              const ts = this.now()
              tab.lastUsedAt = ts
              tab.commandTypedAt = ts
              tab.commandCompleted = false
              this.schedule(tab)
            }
            return answer
          }

          const run = this.agentRunTail.then(() =>
            this.runNewOrReusedAgentCommand(call, parsed.name),
          )
          this.agentRunTail = run.then(
            () => undefined,
            () => undefined,
          )
          return await run
        }

        case 'reply': {
          if (call.fromDevice !== false) {
            return agentFailure('restricted', 'Remote reply execution is not allowed')
          }
          const normalized = normalizeReplyCommand(call.command)
          if (normalized === null) {
            return agentFailure('failed', 'Invalid reply command')
          }
          const workspace = this.resolveAgentWorkspace(rowId, call.folder)
          if (workspace === undefined) {
            return agentFailure('restricted', 'Workspace mismatch')
          }
          if (
            !this.pendingReplies.consume({
              rowId,
              sessionId: call.sessionId,
              workspace,
              command: normalized,
            })
          ) {
            return agentFailure(
              'restricted',
              'Reply execution requires a trusted user confirmation',
            )
          }
          const scope: Scope = {
            id: rowId,
            workspace,
            baseProject: workspace,
            session: call.sessionId,
          }
          this.opening.add(scope)
          try {
            const verified = await this.verifySessionSummary(call.sessionId, workspace)
            if (!verified) return agentFailure('restricted', 'Workspace mismatch')
            scope.baseProject = verified.baseProject
            if (
              this.closed ||
              !this.opening.has(scope) ||
              this.resolveBoundRow(call.sessionId) !== rowId ||
              !this.matchesWorkspace(rowId, workspace)
            ) {
              return agentFailure('not_found', 'Session is no longer active')
            }
          } finally {
            this.opening.delete(scope)
          }
          return await this.openAgentTab(
            scope,
            { ...call, folder: workspace, command: normalized },
            { emitOpened: false },
          )
        }

        case 'script': {
          if (call.fromDevice !== false) {
            return agentFailure('restricted', 'Remote project scripts are not allowed')
          }
          const problem = validateScriptCommand(call.command)
          if (problem !== null) return problem
          const workspace = this.resolveAgentWorkspace(rowId, call.folder)
          if (workspace === undefined) {
            return agentFailure('restricted', 'Workspace mismatch')
          }
          const scope: Scope = {
            id: rowId,
            workspace,
            baseProject: workspace,
            session: call.sessionId,
          }
          this.opening.add(scope)
          try {
            const verified = await this.verifySessionSummary(call.sessionId, workspace)
            if (!verified) return agentFailure('restricted', 'Workspace mismatch')
            scope.baseProject = verified.baseProject
            if (
              this.closed ||
              !this.opening.has(scope) ||
              this.resolveBoundRow(call.sessionId) !== rowId ||
              !this.matchesWorkspace(rowId, workspace)
            ) {
              return agentFailure('not_found', 'Session is no longer active')
            }
          } finally {
            this.opening.delete(scope)
          }
          return await this.openAgentTab(
            scope,
            { ...call, folder: workspace },
            { emitOpened: true },
          )
        }
      }
    } catch {
      return agentFailure('failed', 'Terminal operation failed')
    }
  }

  /** Trusted local `host:terminal-turn-ended` notification. Releases agent control for `sessionId`. */
  turnEnded(sessionId: string): void {
    if (this.closed || typeof sessionId !== 'string' || sessionId.length === 0) return
    for (const tab of this.tabs.values()) {
      if (tab.session === sessionId) {
        tab.manager.turnEnded(sessionId)
      }
    }
  }

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('session_closed')
    if (
      !Number.isSafeInteger(id) ||
      id < 0 ||
      !Number.isSafeInteger(token) ||
      token <= 0 ||
      !data ||
      typeof data !== 'object' ||
      Array.isArray(data)
    )
      invalidTerminalRequest()
    const raw = data as Record<string, unknown>
    const { action, terminal } = raw
    const fields = (...keys: string[]): void => checkTerminalFields(raw, ...keys)
    try {
      const session = this.session(id)
      if (action === 'list' || action === 'create') {
        fields(...(action === 'create' ? ['cols', 'rows', 'signIn'] : []))
        const workspace = this.ctx.workspace(id, raw.project)
        const header = { project: workspace, session, action }
        const dimensions = action === 'create' ? parseTerminalSize(raw.cols, raw.rows) : null
        const scope: Scope = { id, workspace, baseProject: workspace, session }
        this.opening.add(scope)
        try {
          if (session !== null) {
            const verified = await this.verifySessionSummary(session, workspace)
            if (!verified) throw new PreviewError('operation_restricted')
            scope.baseProject = verified.baseProject
          }
          if (
            this.closed ||
            !this.opening.has(scope) ||
            this.session(id) !== session ||
            !this.matchesWorkspace(id, workspace)
          )
            throw new PreviewError('session_closed')
          if (dimensions) {
            const tab = await this.create(scope, dimensions, raw.signIn)
            return { ...header, tab: summary(tab) }
          }
        } finally {
          this.opening.delete(scope)
        }
        const tabs = []
        let reclaimedCount = 0
        for (const tab of [...this.tabs.values()]) {
          if (session === null) {
            if (tab.session !== null || tab.workspace !== workspace) continue
            if (tab.id !== id || tab.detached) {
              if (!this.isDetachedDraft(tab)) continue
              if (tab.info.exitCode !== null) {
                this.stop(tab)
                continue
              }
              tab.id = id
              tab.detached = false
              tab.baseProject = scope.baseProject
              reclaimedCount++
            }
            tabs.push(summary(tab))
            this.schedule(tab)
            continue
          }
          if (tab.id !== id) continue
          if (tab.workspace !== workspace) {
            if (tab.session === null) {
              // Keep main-project draft PTYs alive in background for later reclaim by a local draft
              // of the same project; never mix them into the worktree session or kill running commands.
              if (tab.info.exitCode !== null) {
                this.stop(tab)
              } else {
                tab.detached = true
                clearTimeout(tab.timer)
                tab.timer = undefined
              }
            } else if (tab.session === session) {
              // A bound session whose active workspace moved drops its old-workspace tabs cleanly.
              this.stop(tab)
              this.ctx.emit(tab.id, {
                action: 'removed',
                project: tab.workspace,
                session: tab.session,
                terminal: tab.info.id,
              })
            }
            continue
          }
          if (tab.session === null && !tab.detached) {
            await tab.manager.assign(workspace, session)
            tab.session = session
            tab.baseProject = scope.baseProject
          }
          if (tab.session !== session || tab.detached) continue
          tabs.push(summary(tab))
          this.schedule(tab)
        }
        let preservedDraftCount = 0
        if (session !== null) {
          for (const tab of this.tabs.values()) {
            if (
              tab.baseProject === scope.baseProject &&
              tab.workspace !== workspace &&
              tab.info.exitCode === null &&
              this.isDetachedDraft(tab)
            ) {
              preservedDraftCount++
            }
          }
        }
        this.syncDetachedBusy()
        return { ...header, tabs, preservedDraftCount, reclaimedCount }
      }

      if (action === 'runReply') {
        fields('anchor', 'command', 'notify', 'confirmed')
        const { anchor, command, notify } = parseRunReplyRequest(raw)
        if (session === null) throw new PreviewError('session_not_started')
        const workspace = this.ctx.workspace(id, raw.project)
        if (this.resolveBoundRow(session) !== id) throw new PreviewError('operation_restricted')
        if (typeof this.ctx.replyCommand !== 'function') {
          throw new PreviewError('operation_restricted')
        }
        if (!this.ctx.replyCommand(id, anchor, command)) {
          throw new PreviewError('conflict')
        }
        const scope: Scope = { id, workspace, baseProject: workspace, session }
        this.opening.add(scope)
        let pendingGrant: { release(): void } | undefined
        try {
          const verified = await this.verifySessionSummary(session, workspace)
          if (!verified) throw new PreviewError('operation_restricted')
          scope.baseProject = verified.baseProject
          if (
            this.closed ||
            !this.opening.has(scope) ||
            this.resolveBoundRow(session) !== id ||
            !this.matchesWorkspace(id, workspace)
          ) {
            throw new PreviewError('session_closed')
          }
          if (!this.ctx.replyCommand(id, anchor, command)) {
            throw new PreviewError('conflict')
          }
          pendingGrant = this.pendingReplies.register({
            rowId: id,
            sessionId: session,
            workspace,
            command,
          })
          const result = await this.ctx.port.request('sessions.runCommand', {
            sessionId: session,
            command,
            notify,
          })
          if (
            !result ||
            typeof result.terminalId !== 'string' ||
            result.terminalId.length === 0 ||
            typeof result.notified !== 'boolean'
          ) {
            throw new PreviewError('request_failed')
          }
          const tab = this.tabs.get(result.terminalId)
          if (
            this.closed ||
            !this.opening.has(scope) ||
            this.resolveBoundRow(session) !== id ||
            !this.matchesWorkspace(id, workspace)
          ) {
            if (tab) this.stop(tab)
            throw new PreviewError('session_closed')
          }
          if (
            !tab ||
            tab.detached ||
            tab.id !== id ||
            tab.session !== session ||
            tab.workspace !== workspace
          ) {
            throw new PreviewError('session_closed')
          }
          this.schedule(tab)
          return {
            action: 'runReply',
            project: workspace,
            session,
            tab: summary(tab),
            notified: result.notified,
          }
        } finally {
          pendingGrant?.release()
          this.opening.delete(scope)
        }
      }

      if (
        typeof action !== 'string' ||
        ![
          'input',
          'resize',
          'scroll',
          'search',
          'rename',
          'restart',
          'kill',
          'takeOver',
          'handBack',
          'revokeAccess',
        ].includes(action)
      )
        invalidTerminalRequest()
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
            !existing.detached &&
            existing.id === id &&
            existing.session === session &&
            typeof raw.project === 'string' &&
            existing.workspace === raw.project
          ) {
            this.stop(existing)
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
        tab.detached ||
        tab.id !== id ||
        tab.workspace !== workspace ||
        tab.session !== session
      )
        throw new PreviewError('not_found')
      switch (action) {
        case 'input': {
          fields('terminal', 'text')
          const text = parseTerminalInput(raw.text)
          if (tab.info.exitCode !== null) throw new PreviewError('session_closed')
          if (
            tab.info.control.kind === 'agent' &&
            text !== CTRL_C &&
            tab.info.waiting !== 'password'
          ) {
            throw new PreviewError('operation_restricted')
          }
          tab.lastUsedAt = this.now()
          if (tab.screen.buffer.active.viewportY !== tab.screen.buffer.active.baseY) {
            tab.screen.scrollToBottom()
            this.schedule(tab)
          }
          tab.manager.input(terminalId, text)
          break
        }
        case 'takeOver': {
          fields('terminal')
          if (session === null) throw new PreviewError('session_not_started')
          if (!tab.manager.takeOver(terminalId)) throw new PreviewError('conflict')
          tab.lastUsedAt = this.now()
          this.schedule(tab)
          return { ...header, terminal: terminalId, tab: summary(tab) }
        }
        case 'handBack': {
          fields('terminal')
          if (session === null) throw new PreviewError('session_not_started')
          if (!tab.manager.handBack(terminalId)) throw new PreviewError('conflict')
          tab.lastUsedAt = this.now()
          this.schedule(tab)
          return { ...header, terminal: terminalId, tab: summary(tab) }
        }
        case 'revokeAccess': {
          fields('terminal')
          if (session === null) throw new PreviewError('session_not_started')
          if (tab.info.owner !== null) throw new PreviewError('operation_restricted')
          if (typeof this.ctx.terminalRow === 'function' && this.resolveBoundRow(session) !== id) {
            throw new PreviewError('operation_restricted')
          }
          await this.ctx.port.request('terminals.revokeAccess', { sessionId: session, terminalId })
          if (
            this.closed ||
            this.tabs.get(terminalId) !== tab ||
            tab.detached ||
            tab.id !== id ||
            tab.workspace !== workspace ||
            this.session(id) !== session ||
            !this.matchesWorkspace(id, workspace)
          ) {
            throw new PreviewError('session_closed')
          }
          tab.lastUsedAt = this.now()
          this.schedule(tab)
          return { ...header, terminal: terminalId, tab: summary(tab) }
        }
        case 'resize': {
          fields('terminal', 'cols', 'rows')
          const { cols, rows } = parseTerminalSize(raw.cols, raw.rows)
          tab.manager.resize(terminalId, cols, rows)
          tab.screen.resize(cols, rows)
          if (tab.search) tab.search.dirty = true
          this.schedule(tab)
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
        case 'rename': {
          fields('terminal', 'name')
          if (typeof raw.name !== 'string' || /[\p{Cc}\ud800-\udfff]/u.test(raw.name))
            invalidTerminalRequest()
          if ('problem' in terminalName(raw.name)) invalidTerminalRequest()
          tab.manager.rename(terminalId, raw.name)
          break
        }
        case 'restart': {
          fields('terminal')
          if (tab.info.exitCode === null || tab.restarting) {
            throw new PreviewError('operation_restricted')
          }
          const scope: Scope = {
            id,
            workspace,
            baseProject: tab.baseProject,
            session,
          }
          tab.restarting = true
          tab.restartScope = scope
          this.opening.add(scope)
          try {
            if (session !== null) {
              const verified = await this.verifySessionSummary(session, workspace)
              if (!verified) throw new PreviewError('operation_restricted')
              tab.baseProject = verified.baseProject
              scope.baseProject = tab.baseProject
            }
            const dirCheck = new ProjectRegistry(this.platform())
            dirCheck.set([workspace])
            const matched = await dirCheck.match(workspace)
            if (!matched) throw new PreviewError('create_failed')
            if (
              this.closed ||
              !this.opening.has(scope) ||
              this.tabs.get(terminalId) !== tab ||
              tab.detached ||
              tab.id !== id ||
              tab.workspace !== workspace ||
              this.session(id) !== session ||
              !this.matchesWorkspace(id, workspace)
            )
              throw new PreviewError('session_closed')
            let restarted: TerminalInfo
            try {
              tab.manager.setShellPath(this.shellPath())
              restarted = await tab.manager.restart(terminalId)
            } catch {
              if (!this.opening.has(scope) || this.closed || this.tabs.get(terminalId) !== tab) {
                throw new PreviewError('session_closed')
              }
              throw new PreviewError('create_failed')
            }
            if (
              this.closed ||
              !this.opening.has(scope) ||
              this.tabs.get(terminalId) !== tab ||
              tab.detached ||
              tab.id !== id ||
              tab.workspace !== workspace ||
              this.session(id) !== session ||
              !this.matchesWorkspace(id, workspace)
            ) {
              if (this.tabs.get(terminalId) === tab) {
                this.stop(tab)
              } else {
                try {
                  tab.manager.kill(terminalId)
                } catch {
                  // Already stopped.
                }
                tab.manager.dispose()
              }
              throw new PreviewError('session_closed')
            }
            tab.info = restarted
            tab.commandTypedAt = null
            tab.commandCompleted = false
            tab.lastUsedAt = this.now()
            tab.screen.reset()
            if (tab.search) tab.search.dirty = true
            this.syncDetachedBusy()
            this.schedule(tab)
            return { ...header, terminal: terminalId, tab: summary(tab) }
          } finally {
            this.opening.delete(scope)
            tab.restartScope = undefined
            tab.restarting = false
          }
        }
        case 'kill':
          fields('terminal')
          this.stop(tab)
          break
        default:
          invalidTerminalRequest()
      }
      return { ...header, terminal: terminalId }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  receive(event: HostEvent): void {
    if (
      event.type !== 'session.removed' &&
      event.type !== 'session.summary' &&
      event.type !== 'projects.changed'
    )
      return
    const ended = (scope: Scope): boolean => {
      if (event.type === 'session.removed') return scope.session === event.sessionId
      if (event.type === 'session.summary') {
        if (scope.session !== event.summary.id) return false
        const nextWorkspace = activeWorkspaceOf(event.summary, this.platform())
        if (nextWorkspace !== scope.workspace) return true
        if (event.summary.projectPath) scope.baseProject = event.summary.projectPath
        return false
      }
      return !event.projects.some(
        (p) => p.path === scope.baseProject && !p.archivedAt && !p.missing,
      )
    }
    for (const scope of [...this.opening]) {
      if (ended(scope)) {
        this.opening.delete(scope)
        scope.abort?.()
      }
    }
    for (const tab of [...this.tabs.values()]) {
      if (ended(tab)) {
        const detached = this.isDetachedDraft(tab)
        this.stop(tab)
        if (!detached) {
          this.ctx.emit(tab.id, {
            action: 'removed',
            project: tab.workspace,
            session: tab.session,
            terminal: tab.info.id,
          })
        }
      }
    }
    this.syncDetachedBusy()
  }

  async close(): Promise<void> {
    this.closed = true
    this.lastDetachedBusy = 0
    const pendingScopes = [...this.opening]
    this.opening.clear()
    for (const scope of pendingScopes) scope.abort?.()
    this.pendingReplies.clear()
    for (const tab of [...this.tabs.values()]) this.stop(tab)
    await Promise.all(this.stopping)
  }
}
