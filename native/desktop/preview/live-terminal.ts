// Only the live desktop owns a PTY. xterm parses the stream here, without a DOM,
// so neither VT control sequences nor a growing scrollback cross the UI pipe.
import { Buffer } from 'node:buffer'
import process from 'node:process'
import type { Terminal } from '@xterm/xterm'
import type { HostEvent } from '@shared/agent-host'
import { createRedactor, REDACTED } from '@shared/log/redact'
import { TERMINAL_FLOW, terminalName, type TerminalInfo } from '@shared/terminal-host'
import { version } from '../../../package.json'
import { ProjectRegistry } from '../../../src/terminal-host/projects'
import { stripPasswordPromptSuffix } from '../../../src/terminal-host/sensitive-output'
import type { PtySpawn, TerminalManager } from '../../../src/terminal-host/terminals'
import type { ServiceContext } from './live-services'
import { PreviewError } from './protocol'

interface Scope {
  id: number
  project: string
  session: string | null
}

interface Tab extends Scope {
  info: TerminalInfo
  manager: TerminalManager
  screen: Terminal
  timer?: NodeJS.Timeout
}

const PORT = 'gpui'
const redact = createRedactor()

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
        redact(value) === value,
    ),
  )
}

function invalid(): never {
  throw new PreviewError('invalid_request')
}

function size(cols: unknown, rows: unknown): { cols: number; rows: number } {
  // Bound the number of cells in a single frame, even for a malformed client.
  if (
    typeof cols !== 'number' ||
    !Number.isInteger(cols) ||
    cols < 2 ||
    cols > 400 ||
    typeof rows !== 'number' ||
    !Number.isInteger(rows) ||
    rows < 1 ||
    rows > 160
  )
    invalid()
  return { cols, rows }
}

function summary({ info, screen }: Tab) {
  return {
    terminal: info.id,
    name: redact(info.name ?? info.shell),
    exitCode: info.exitCode,
    busy: info.busy,
    cols: screen.cols,
    rows: screen.rows,
  }
}

// Byte offsets match GPUI StyledText; a wide character consumes two xterm cells.
type Run = [row: number, start: number, end: number, fg: number, bg: number, bold: boolean]

// The first 16 indices are theme tokens. Send explicit RGB colours above
// the palette range, including the xterm 6x6x6 colour cube and greyscale.
function color(value: number, rgb: boolean): number {
  if (rgb) return value + 256
  if (value < 16) return value
  if (value >= 232) return (8 + (value - 232) * 10) * 0x010101 + 256
  const n = value - 16
  const channel = (i: number): number => (i === 0 ? 0 : 55 + 40 * i)
  return (
    (channel(Math.floor(n / 36)) << 16) +
    (channel(Math.floor(n / 6) % 6) << 8) +
    channel(n % 6) +
    256
  )
}

function display(screen: Terminal) {
  const buffer = screen.buffer.active
  const top = buffer.viewportY
  const lines: string[] = []
  const runs: Run[] = []
  const cell = buffer.getNullCell()
  for (let y = 0; y < screen.rows; y++) {
    const line = buffer.getLine(top + y)
    let text = ''
    let bytes = 0
    let run: Run | undefined
    for (let x = 0; line && x < screen.cols; x++) {
      const c = line.getCell(x, cell)
      if (!c || !c.getWidth()) continue
      const glyph = c.isInvisible() ? ' '.repeat(c.getWidth()) : c.getChars() || ' '
      text += glyph
      const start = bytes
      bytes += Buffer.byteLength(glyph)
      let fg = c.isFgDefault() ? -1 : color(c.getFgColor(), c.isFgRGB())
      let bg = c.isBgDefault() ? -1 : color(c.getBgColor(), c.isBgRGB())
      if (c.isInverse()) [fg, bg] = [bg < 0 ? 0 : bg, fg < 0 ? 7 : fg]
      const bold = !!c.isBold()
      if (fg < 0 && bg < 0 && !bold) continue
      if (run && run[2] === start && run[3] === fg && run[4] === bg && run[5] === bold) {
        run[2] = bytes
      } else if (runs.length < 4096) {
        run = [y, start, bytes, fg, bg, bold]
        runs.push(run)
      }
    }
    // A single cell can contain an arbitrary run of combining characters.
    lines.push(bytes > 4096 ? REDACTED : text.trimEnd())
  }
  // Mask the logical line before splitting it back into screen rows: a secret
  // can span a soft wrap, a colour change or several PTY callbacks.
  let privateKey = false
  for (let i = 0; i < lines.length;) {
    let end = i + 1
    while (end < lines.length && buffer.getLine(top + end)?.isWrapped) end++
    let prefix = ''
    if (i === 0) {
      let start = top
      while (
        start > 0 &&
        top - start < 128 &&
        buffer.getLine(start)?.isWrapped &&
        prefix.length < 4096
      ) {
        prefix = (buffer.getLine(--start)?.translateToString(true) ?? '') + prefix
      }
      if (buffer.getLine(start)?.isWrapped) {
        lines.fill(REDACTED, i, end)
        i = end
        continue
      }
    }
    const original = prefix + lines.slice(i, end).join('')
    if (/-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----/.test(original)) privateKey = true
    const safe = privateKey ? REDACTED : redact(stripPasswordPromptSuffix(original).text)
    if (/-----END [A-Z0-9 ]*PRIVATE KEY-----/.test(original)) privateKey = false
    if (safe !== original) {
      lines[i] = prefix ? REDACTED : safe
      lines.fill('', i + 1, end)
    }
    i = end
  }
  return {
    lines,
    runs,
    top,
    base: buffer.baseY,
    cursorX: buffer.cursorX,
    cursorY: buffer.baseY + buffer.cursorY - top,
    applicationCursor: screen.modes.applicationCursorKeysMode,
    bracketedPaste: screen.modes.bracketedPasteMode,
  }
}

export class TerminalService {
  private readonly tabs = new Map<string, Tab>()
  private readonly opening = new Set<Scope>()
  private readonly stopping = new Set<Promise<void>>()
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

  private schedule(tab: Tab): void {
    if (tab.timer || this.closed) return
    tab.timer = setTimeout(() => {
      tab.timer = undefined
      if (this.closed || this.tabs.get(tab.info.id) !== tab || this.session(tab.id) !== tab.session)
        return
      this.ctx.emit(tab.id, {
        action: 'screen',
        project: tab.project,
        session: tab.session,
        ...summary(tab),
        ...display(tab.screen),
      })
    }, 16)
  }

  private stop(tab: Tab): void {
    this.tabs.delete(tab.info.id)
    clearTimeout(tab.timer)
    tab.screen.dispose()
    tab.manager.kill(tab.info.id)
    tab.manager.dispose()
  }

  private async create(scope: Scope, dimensions: { cols: number; rows: number }): Promise<Tab> {
    const [{ Terminal }, { TerminalManager }, { killWindowsProcessTree }, unicode] =
      await Promise.all([
        import('@xterm/xterm'),
        import('../../../src/terminal-host/terminals'),
        import('../../../src/terminal-host/windows-kill'),
        import('../../../src/renderer/src/features/terminal/unicode-provider'),
      ])
    if (!this.opening.has(scope)) throw new PreviewError('session_closed')
    const projects = new ProjectRegistry(process.platform)
    projects.set([scope.project])
    const screen = new Terminal({
      ...dimensions,
      scrollback: TERMINAL_FLOW.scrollback,
      allowProposedApi: true,
      logLevel: 'off',
    })
    screen.unicode.register(unicode.MODERN_UNICODE_PROVIDER)
    screen.unicode.activeVersion = unicode.MODERN_UNICODE_VERSION
    // Each manager has exactly one registered root. An in-flight create for
    // another project cannot change its project registry or inherit its port.
    const manager = new TerminalManager({
      platform: process.platform,
      appVersion: version,
      env: shellEnvironment(),
      projects,
      loadPty: async () => {
        const spawn = await this.loadPty()
        if (!this.opening.has(scope)) throw new PreviewError('session_closed')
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
            manager.ack(PORT, id, data.length)
            this.schedule(tab)
          })
        },
        info: (info) => {
          const tab = this.tabs.get(info.id)
          if (tab) {
            tab.info = info
            this.schedule(tab)
          }
        },
        // This local port stays attached until it is explicitly destroyed.
        replay: () => {},
        removed: () => {},
      },
    })
    try {
      const info = await manager.create(PORT, {
        projectPath: scope.project,
        ...dimensions,
        ...(scope.session === null ? {} : { sessionId: scope.session }),
      })
      if (
        !this.opening.has(scope) ||
        this.session(scope.id) !== scope.session ||
        this.ctx.project(scope.project) !== scope.project
      )
        throw new PreviewError('session_closed')
      const tab: Tab = { ...scope, screen, manager, info }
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
      invalid()
    const raw = data as Record<string, unknown>
    const { action, terminal } = raw
    const fields = (...keys: string[]): void => {
      if (
        Object.keys(raw).some((key) => key !== 'action' && key !== 'project' && !keys.includes(key))
      )
        invalid()
    }
    try {
      const project = this.ctx.project(raw.project)
      const session = this.session(id)
      const header = { project, session, action }
      if (action === 'list' || action === 'create') {
        fields(...(action === 'create' ? ['cols', 'rows'] : []))
        const dimensions = action === 'create' ? size(raw.cols, raw.rows) : null
        const scope = { id, project, session }
        this.opening.add(scope)
        try {
          if (session !== null) {
            const rows = await this.ctx.port.request('sessions.list', {
              projectPath: project,
              excludeArchived: true,
            })
            if (!rows.some((s) => s.id === session && !s.archivedAt && s.projectPath === project))
              throw new PreviewError('operation_restricted')
          }
          if (!this.opening.has(scope) || this.session(id) !== session)
            throw new PreviewError('session_closed')
          if (dimensions) {
            const tab = await this.create(scope, dimensions)
            return { ...header, tab: summary(tab) }
          }
        } finally {
          this.opening.delete(scope)
        }
        const tabs = []
        for (const tab of this.tabs.values()) {
          if (tab.id !== id || tab.project !== project) continue
          if (tab.session === null && session !== null) {
            await tab.manager.assign(project, session)
            tab.session = session
          }
          if (tab.session !== session) continue
          tabs.push(summary(tab))
          this.schedule(tab)
        }
        return { ...header, tabs }
      }
      if (
        typeof action !== 'string' ||
        !['input', 'resize', 'scroll', 'rename', 'kill'].includes(action)
      )
        invalid()
      if (typeof terminal !== 'string' || !terminal || terminal.length > 128) invalid()
      const tab = this.tabs.get(terminal)
      if (!tab || tab.id !== id || tab.project !== project || tab.session !== session)
        throw new PreviewError('not_found')
      switch (action) {
        case 'input': {
          fields('terminal', 'text')
          const text = raw.text
          if (
            typeof text !== 'string' ||
            !text ||
            /[\ud800-\udfff]/u.test(text) ||
            Buffer.byteLength(text) > TERMINAL_FLOW.maxInputBytes
          )
            invalid()
          if (tab.info.exitCode !== null) throw new PreviewError('session_closed')
          if (tab.screen.buffer.active.viewportY !== tab.screen.buffer.active.baseY) {
            tab.screen.scrollToBottom()
            this.schedule(tab)
          }
          tab.manager.input(terminal, text)
          break
        }
        case 'resize': {
          fields('terminal', 'cols', 'rows')
          const { cols, rows } = size(raw.cols, raw.rows)
          tab.manager.resize(terminal, cols, rows)
          tab.screen.resize(cols, rows)
          this.schedule(tab)
          break
        }
        case 'scroll': {
          fields('terminal', 'lines')
          const lines = raw.lines
          if (
            typeof lines !== 'number' ||
            !Number.isInteger(lines) ||
            Math.abs(lines) > TERMINAL_FLOW.scrollback
          )
            invalid()
          tab.screen.scrollLines(lines)
          this.schedule(tab)
          break
        }
        case 'rename': {
          fields('terminal', 'name')
          if (typeof raw.name !== 'string' || /[\p{Cc}\ud800-\udfff]/u.test(raw.name)) invalid()
          if ('problem' in terminalName(raw.name)) invalid()
          tab.manager.rename(terminal, raw.name)
          break
        }
        case 'kill':
          fields('terminal')
          this.stop(tab)
          break
        default:
          invalid()
      }
      return { ...header, terminal }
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
      if (event.type === 'session.summary')
        return scope.session === event.summary.id && !!event.summary.archivedAt
      return !event.projects.some((p) => p.path === scope.project && !p.archivedAt && !p.missing)
    }
    for (const scope of this.opening) {
      if (ended(scope)) this.opening.delete(scope)
    }
    for (const tab of this.tabs.values()) {
      if (ended(tab)) {
        this.stop(tab)
        this.ctx.emit(tab.id, {
          action: 'removed',
          project: tab.project,
          session: tab.session,
          terminal: tab.info.id,
        })
      }
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.opening.clear()
    for (const tab of this.tabs.values()) this.stop(tab)
    await Promise.all(this.stopping)
  }
}
