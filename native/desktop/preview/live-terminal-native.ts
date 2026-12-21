import { TERMINAL_FLOW } from '@shared/terminal-host'
import { hostKernel, type ScreenHandle } from '../../../src/agent-host/native-kernel'
import type { Run } from './live-terminal-screen'

interface Page {
  lines: [text: string, continued: boolean][]
  runs: Run[]
  cursorX: number
  cursorY: number
  applicationCursor: boolean
  bracketedPaste: boolean
}

export class RustTerminal {
  private handle: ScreenHandle
  private viewport: number | null = null
  private reply?: (response: string) => void
  private disposed = false

  constructor(
    public cols: number,
    public rows: number,
  ) {
    this.handle = this.create()
  }

  private create(): ScreenHandle {
    const { NativeScreen } = hostKernel()
    return new NativeScreen(this.cols, this.rows, TERMINAL_FLOW.scrollback)
  }

  get buffer() {
    const baseY = this.handle.base
    const viewportY = Math.min(this.viewport ?? baseY, baseY)
    return { active: { baseY, viewportY, length: baseY + this.rows } }
  }

  page(start: number, count: number, styled: boolean): Page {
    return JSON.parse(this.handle.page(start, count, styled)) as Page
  }

  onData(reply: (response: string) => void): void {
    this.reply = reply
  }

  write(data: string, done: () => void): void {
    if (this.disposed) return
    const handle = this.handle
    const replies = handle.write(data)
    // TerminalManager accounts sent bytes after calling its sink.
    queueMicrotask(() => {
      if (this.disposed) return
      if (this.handle === handle) for (const reply of replies) this.reply?.(reply)
      done()
    })
  }

  resize(cols: number, rows: number): void {
    this.handle.resize(cols, rows)
    this.cols = cols
    this.rows = rows
    if (this.viewport !== null) this.scrollToLine(this.viewport)
  }

  scrollToLine(line: number): void {
    this.viewport = line >= this.handle.base ? null : Math.max(0, line)
  }

  scrollToBottom(): void {
    this.viewport = null
  }

  scrollLines(lines: number): void {
    this.scrollToLine(this.buffer.active.viewportY + lines)
  }

  reset(): void {
    this.handle = this.create()
    this.viewport = null
  }

  dispose(): void {
    this.disposed = true
    this.reply = undefined
  }
}
