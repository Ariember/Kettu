// Only the live desktop owns a PTY. xterm parses the stream here, without a DOM,
// so neither VT control sequences nor a growing scrollback cross the UI pipe.
import process from 'node:process'
import type { Terminal } from '@xterm/xterm'
import type { HostEvent } from '@shared/agent-host'
import { terminalName, type TerminalInfo } from '@shared/terminal-host'
import { version } from '../../../package.json'
import { ProjectRegistry } from '../../../src/terminal-host/projects'
import type { PtySpawn, TerminalManager } from '../../../src/terminal-host/terminals'
import type { ServiceContext } from './live-services'
import {
  activeWorkspaceOf,
  checkTerminalFields,
  displayTerminalScreen,
  invalidTerminalRequest,
  loadTerminalScreenFactory,
  parseScrollLines,
  parseSearchParams,
  parseTerminalId,
  parseTerminalInput,
  parseTerminalSize,
  redactTerminalText,
  runTerminalSearch,
  terminalSummary,
  type TabSearch,
} from './live-terminal-screen'
import { PreviewError } from './protocol'

interface Scope {
  id: number
  workspace: string
  baseProject: string
  session: string | null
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
}

const PORT = 'gpui'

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

function summary({ info, screen }: Tab) {
  return terminalSummary(info, screen)
}

export class TerminalService {
  private readonly tabs = new Map<string, Tab>()
  private readonly opening = new Set<Scope>()
  private readonly stopping = new Set<Promise<void>>()
  private lastDetachedBusy = 0
  private closed = false

  constructor(private readonly ctx: ServiceContext) {}

  protected async loadPty(): Promise<PtySpawn> {
    const { loadNodePty } = await import('../../../src/terminal-host/pty-loader')
    return loadNodePty(process.platform)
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
    tab.info = info
    if (info.exitCode !== null && this.isDetachedDraft(tab)) {
      this.stop(tab)
      return
    }
    this.syncDetachedBusy()
    this.schedule(tab)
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
    tab.screen.dispose()
    tab.manager.kill(tab.info.id)
    tab.manager.dispose()
    this.syncDetachedBusy()
  }

  private async create(scope: Scope, dimensions: { cols: number; rows: number }): Promise<Tab> {
    const [createScreen, { TerminalManager }, { killWindowsProcessTree }] = await Promise.all([
      loadTerminalScreenFactory(),
      import('../../../src/terminal-host/terminals'),
      import('../../../src/terminal-host/windows-kill'),
    ])
    if (!this.opening.has(scope)) throw new PreviewError('session_closed')
    const projects = new ProjectRegistry(process.platform)
    projects.set([scope.workspace])
    const screen = createScreen(dimensions.cols, dimensions.rows)
    // Each manager has exactly one registered root. An in-flight create for
    // another project cannot change its project registry or inherit its port.
    let createdTab: Tab | undefined
    const manager = new TerminalManager({
      platform: process.platform,
      appVersion: version,
      env: shellEnvironment(),
      projects,
      loadPty: async () => {
        const spawn = await this.loadPty()
        const activeScope = createdTab ? createdTab.restartScope : scope
        if (!activeScope || !this.opening.has(activeScope)) throw new PreviewError('session_closed')
        return spawn
      },
      killWindowsTree: (pid) => {
        const task = killWindowsProcessTree(pid)
        this.stopping.add(task)
        return task.finally(() => this.stopping.delete(task))
      },
      sink: {
        data: (id, data) => {
          screen.write(data, () => {
            const tab = this.tabs.get(id)
            if (!tab) return
            if (tab.search) tab.search.dirty = true
            manager.ack(PORT, id, data.length)
            this.schedule(tab)
          })
        },
        info: (info) => {
          this.onTabInfo(info)
        },
        // This local port stays attached until it is explicitly destroyed.
        replay: () => {},
        removed: () => {},
      },
    })
    try {
      const info = await manager.create(PORT, {
        projectPath: scope.workspace,
        ...dimensions,
        ...(scope.session === null ? {} : { sessionId: scope.session }),
      })
      if (
        !this.opening.has(scope) ||
        this.session(scope.id) !== scope.session ||
        !this.matchesWorkspace(scope.id, scope.workspace)
      )
        throw new PreviewError('session_closed')
      const tab: Tab = { ...scope, screen, manager, info, detached: false, restarting: false }
      createdTab = tab
      this.tabs.set(info.id, tab)
      // Reply to terminal status queries (notably PSReadLine's cursor probe).
      screen.onData((reply) => {
        if (
          this.tabs.has(info.id) &&
          tab.info.exitCode === null &&
          reply.startsWith('\x1b[') &&
          /^[?>\d;]+[Rcn]$/.test(reply.slice(2))
        )
          manager.input(info.id, reply)
      })
      this.schedule(tab)
      return tab
    } catch {
      screen.dispose()
      manager.dispose()
      if (!this.opening.has(scope)) throw new PreviewError('session_closed')
      throw new PreviewError('create_failed')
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
        fields(...(action === 'create' ? ['cols', 'rows'] : []))
        const workspace = this.ctx.workspace(id, raw.project)
        const header = { project: workspace, session, action }
        const dimensions = action === 'create' ? parseTerminalSize(raw.cols, raw.rows) : null
        const scope: Scope = { id, workspace, baseProject: workspace, session }
        this.opening.add(scope)
        try {
          if (session !== null) {
            const result = await this.ctx.port.request('sessions.summary', { sessionId: session })
            const summaryRow = result?.summary ?? null
            if (
              !summaryRow ||
              summaryRow.id !== session ||
              activeWorkspaceOf(summaryRow) !== workspace
            )
              throw new PreviewError('operation_restricted')
            scope.baseProject = summaryRow.projectPath || workspace
          }
          if (
            !this.opening.has(scope) ||
            this.session(id) !== session ||
            !this.matchesWorkspace(id, workspace)
          )
            throw new PreviewError('session_closed')
          if (dimensions) {
            const tab = await this.create(scope, dimensions)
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
      if (
        typeof action !== 'string' ||
        !['input', 'resize', 'scroll', 'search', 'rename', 'restart', 'kill'].includes(action)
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
          if (tab.screen.buffer.active.viewportY !== tab.screen.buffer.active.baseY) {
            tab.screen.scrollToBottom()
            this.schedule(tab)
          }
          tab.manager.input(terminalId, text)
          break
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
              const result = await this.ctx.port.request('sessions.summary', { sessionId: session })
              const summaryRow = result?.summary ?? null
              if (
                !summaryRow ||
                summaryRow.id !== session ||
                activeWorkspaceOf(summaryRow) !== workspace
              )
                throw new PreviewError('operation_restricted')
              tab.baseProject = summaryRow.projectPath || workspace
              scope.baseProject = tab.baseProject
            }
            const dirCheck = new ProjectRegistry(process.platform)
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
                tab.manager.kill(terminalId)
                tab.manager.dispose()
              }
              throw new PreviewError('session_closed')
            }
            tab.info = restarted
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
      if (error instanceof PreviewError) throw error
      throw new PreviewError('request_failed')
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
        const nextWorkspace = activeWorkspaceOf(event.summary)
        if (nextWorkspace !== scope.workspace) return true
        if (event.summary.projectPath) scope.baseProject = event.summary.projectPath
        return false
      }
      return !event.projects.some(
        (p) => p.path === scope.baseProject && !p.archivedAt && !p.missing,
      )
    }
    for (const scope of [...this.opening]) {
      if (ended(scope)) this.opening.delete(scope)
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
    this.opening.clear()
    for (const tab of this.tabs.values()) this.stop(tab)
    await Promise.all(this.stopping)
  }
}
